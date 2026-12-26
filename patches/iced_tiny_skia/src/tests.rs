use super::text::Pipeline;
use crate::core::alignment::Vertical;
use crate::core::text::{Alignment, Paragraph as _};
use crate::core::{Color, Font, Pixels, Point, Rectangle, Size, Text as CoreText, Transformation};
use crate::graphics::text::{Paragraph, font_system};

use tiny_skia::Pixmap;

#[test]
fn partial_redraw_does_not_darken_the_first_letter() {
    let bytes = include_bytes!("../../../assets/fonts/Figtree-Regular.ttf");
    font_system()
        .write()
        .expect("font system")
        .load_font(bytes.as_slice().into());
    let text = Paragraph::with_text(CoreText {
        content: "Jan 1, 2025",
        bounds: Size::new(160., 32.),
        size: Pixels(14.),
        font: Font::with_name("Figtree"),
        line_height: Default::default(),
        align_x: Alignment::Left,
        align_y: Vertical::Top,
        shaping: Default::default(),
        wrapping: Default::default(),
    });
    let mut frame = tiny_skia::Pixmap::new(200, 48).expect("frame");
    let pos = Point::new(20.75, 8.);
    let paragraph = crate::graphics::Text::Paragraph {
        paragraph: text.downgrade(),
        position: pos,
        color: Color::WHITE,
        clip_bounds: Rectangle::INFINITE,
        transformation: Transformation::IDENTITY,
    };
    let clip = Rectangle::new(Point::new(21., 8.), Size::new(160., 32.));
    Pipeline::default().draw(
        &paragraph,
        Transformation::IDENTITY,
        &mut frame.as_mut(),
        clip,
    );
    assert!(frame.pixels().iter().any(|p| p.alpha() > 0));
    assert!(
        frame
            .pixels()
            .chunks_exact(200)
            .all(|row| row[..21].iter().all(|p| p.alpha() == 0))
    );
}

#[test]
fn a_layer_in_the_middle_damages_only_its_bounds() {
    use crate::Layer;
    use crate::core::renderer::Quad;
    let layer = |x: f32, color: Color| {
        let bounds = Rectangle::new(Point::new(x, 0.), Size::new(10., 10.));
        let quad = Quad {
            bounds,
            ..Quad::default()
        };
        Layer {
            bounds,
            quads: vec![(quad, color.into())],
            images: Vec::new(),
            text: Vec::new(),
        }
    };
    let (a, b, c) = (layer(0., Color::WHITE), layer(20., Color::WHITE), layer(40., Color::WHITE));
    let hover = layer(25., Color::BLACK);
    let old = [a.clone(), b.clone(), c.clone()];
    let new = [a.clone(), hover.clone(), b.clone(), c.clone()];
    assert_eq!(Layer::changes(&old, &new), [(hover.bounds, 2)]);
    assert_eq!(Layer::changes(&new, &old), [(hover.bounds, 3)]);
    let changed = [a.clone(), layer(20., Color::BLACK), c.clone()];
    assert_eq!(Layer::changes(&old, &changed), [(b.bounds, 2); 2]);
    assert!(Layer::changes(&old, &old).is_empty());
}

#[test]
fn a_row_copy_fills_the_same_pixels_as_tiny_skia() {
    let color = crate::engine::into_color(Color::from_rgb8(18, 52, 200));
    let areas = [(-3., -2., 9., 5.), (5., 7., 1., 1.), (2., 3., 30., 1.), (20., 10., 40., 40.)];
    for blend_mode in [tiny_skia::BlendMode::Source, tiny_skia::BlendMode::SourceOver] {
        for (x, y, width, height) in areas {
            let mut old = tiny_skia::Pixmap::new(32, 24).expect("frame");
            old.fill(tiny_skia::Color::from_rgba8(1, 2, 3, 4));
            let mut new = old.clone();
            let paint = tiny_skia::Paint {
                shader: tiny_skia::Shader::SolidColor(color),
                anti_alias: blend_mode == tiny_skia::BlendMode::SourceOver,
                blend_mode,
                ..Default::default()
            };
            let rect = tiny_skia::Rect::from_xywh(x, y, width, height).expect("area");
            old.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
            let area = Rectangle::new(Point::new(x, y), Size::new(width, height));
            crate::engine::fill(&mut new.as_mut(), area, color);
            assert!(old == new, "{area:?}");
        }
    }
}

#[test]
fn a_blit_of_two_channels_at_a_time_gives_the_bytes_of_one_channel_at_a_time() {
    let mut seed = 7u32;
    let mut byte = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 24) as u8
    };
    let mut image = tiny_skia::Pixmap::new(16, 8).expect("image");
    for (i, pixel) in image.data_mut().chunks_exact_mut(4).enumerate() {
        let alpha = [0, 255, byte()][i % 3];
        pixel.copy_from_slice(&[byte(), byte(), byte(), alpha]);
    }
    let mut frame = tiny_skia::Pixmap::new(20, 12).expect("frame");
    frame.data_mut().iter_mut().for_each(|b| *b = byte());
    let clip = Rectangle::new(Point::new(1., 2.), Size::new(18., 9.));
    for opacity in [1.0, 0.999, 0.5, 0.3, 0.0] {
        let mut new = frame.clone();
        super::text::blit(&mut new.as_mut(), 3, 1, (&image, false), opacity, clip);
        let mut old = frame.clone();
        let scale = (opacity * 256.0).round() as u32;
        for (y, x) in (2..9).flat_map(|y| (3..19).map(move |x| (y, x))) {
            let s = &image.data()[((y - 1) * 16 + x - 3) * 4..][..4];
            let d = &mut old.data_mut()[(y * 20 + x) * 4..][..4];
            let keep = 255 - ((u32::from(s[3]) * scale) >> 8);
            if s[3] > 0 {
                for (s, d) in s.iter().zip(d) {
                    let over = (u32::from(*d) * keep + 255) >> 8;
                    *d = (((u32::from(*s) * scale) >> 8) + over).min(255) as u8;
                }
            }
        }
        assert!(old == new, "{opacity}");
    }
}

#[test]
fn a_flat_path_in_the_rows_of_the_clip_area_gives_the_same_pixels() {
    use crate::core::{border, renderer::Quad};
    let mut seed = 10u32;
    let mut next = |below: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % below
    };
    for case in 0..600 {
        let scale = [1.0, 1.25, 1.5, 2.0, 1.1][case % 5];
        let mut at = |below| next(below) as f32 + next(8) as f32 / 8.0;
        let bounds = Rectangle::new(Point::new(at(30), at(30)), Size::new(at(40) + 4.0, at(40) + 4.0));
        let radius = next(1 + bounds.width.min(bounds.height) as u32 / 2) as f32 + 0.5;
        let quad = Quad {
            bounds,
            border: border::rounded(radius),
            ..Quad::default()
        };
        let alpha = [1.0, 0.6][case % 2];
        let color = Color::from_rgba(0.1, 0.7, 0.4, alpha).into();
        let mut old = tiny_skia::Pixmap::new(96, 96).expect("frame");
        old.data_mut().iter_mut().for_each(|b| *b = next(256) as u8);
        let scale = Transformation::scale(scale);
        let mut full = old.clone();
        let frame = Rectangle::new(Point::ORIGIN, Size::new(96.0, 96.0));
        crate::engine::draw_quad(&quad, &color, scale, &mut full.as_mut(), frame);
        let (x, y) = (next(90) as f32, next(90) as f32);
        let size = Size::new(1.0 + next(96 - x as u32) as f32, 1.0 + next(96 - y as u32) as f32);
        let clip = Rectangle::new(Point::new(x, y), size);
        let mut part = old.clone();
        crate::engine::draw_quad(&quad, &color, scale, &mut part.as_mut(), clip);
        for (i, pixel) in part.pixels().iter().enumerate() {
            let inside = clip.contains(Point::new((i % 96) as f32, (i / 96) as f32));
            let want = if inside { full.pixels()[i] } else { old.pixels()[i] };
            assert!(*pixel == want, "case {case} {quad:?} {clip:?} pixel {i}");
        }
    }
}

#[test]
fn an_opaque_bar_above_a_scrolled_pane_cuts_the_damage() {
    use crate::Layer;
    use crate::core::{border, renderer::Quad};
    let area = |x, y, width, height| Rectangle::new(Point::new(x, y), Size::new(width, height));
    let layer = |bounds, quads: Vec<(Quad, Color)>| Layer {
        bounds,
        quads: quads.into_iter().map(|(quad, color)| (quad, color.into())).collect(),
        images: Vec::new(),
        text: Vec::new(),
    };
    let quad = |bounds, radius: f32| Quad {
        bounds,
        border: border::rounded(radius),
        ..Quad::default()
    };
    let pane = |height| layer(area(10., 10., 80., height), Vec::new());
    let bar = |color, radius| layer(area(10., 10., 80., 20.), vec![(quad(area(9.5, 10., 81., 20.4), radius), color)]);
    let cut = |old: &[Layer], new: &[Layer], scale| {
        let damage = Layer::changes(old, new).into_iter();
        let round = |at: Rectangle| crate::engine::round_out(at * scale);
        let shown = damage.filter_map(|(at, above)| Layer::hidden(round(at), &new[above..], scale));
        shown.collect::<Vec<_>>()
    };
    let (gray, clear) = (Color::from_rgb(0.5, 0.5, 0.5), Color::from_rgba(0.5, 0.5, 0.5, 0.9));
    let old = [pane(60.), bar(gray, 0.)];
    let new = [pane(59.99), bar(gray, 0.)];
    assert_eq!(cut(&old, &new, 1.), [area(10., 30., 80., 40.); 2]);
    assert_eq!(cut(&old, &new, 2.), [area(20., 60., 160., 80.); 2]);
    let kept = |new: &[Layer]| cut(&old, new, 1.).contains(&area(10., 10., 80., 60.));
    assert!(kept(&[pane(59.99), bar(clear, 0.)]));
    assert!(kept(&[pane(59.99), bar(gray, 2.)]));
    let changed = [pane(59.99), bar(Color::BLACK, 0.)];
    assert!(cut(&old, &changed, 1.).contains(&area(10., 10., 80., 20.)));
}

#[test]
fn the_measured_size_is_the_decoded_size_for_each_orientation() {
    use image::{ExtendedColorType::Rgb8, ImageEncoder, codecs::jpeg::JpegEncoder};
    for orientation in 0..=9 {
        let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
        let mut bytes = Vec::new();
        let mut encoder = JpegEncoder::new(&mut bytes);
        encoder.set_exif_metadata(exif).expect("Set the orientation");
        encoder.write_image(&[90; 8 * 4 * 3], 8, 4, Rgb8).expect("Encode a JPEG");
        let measured = crate::raster::measure(&bytes).expect("Measure the JPEG");
        let handle = crate::core::image::Handle::from_bytes(bytes);
        let decoded = crate::raster::decode(&handle).expect("Decode the JPEG");
        assert_eq!((measured.width, measured.height), (decoded.width(), decoded.height()));
        let turned = (5..=8).contains(&orientation);
        assert_eq!(measured.width == 4, turned, "orientation {orientation}");
    }
}

#[test]
fn a_jpeg_decodes_to_the_same_pixels_without_the_copies() {
    use image::codecs::jpeg::JpegEncoder;
    use image::{DynamicImage, RgbImage};
    let photo = |w: u32, h: u32| {
        RgbImage::from_fn(w, h, |x, y| image::Rgb([x * 7 + y, x * y, x ^ (y * 5)].map(|c| c as u8)))
    };
    let encoded = |image: DynamicImage, quality| {
        let mut jpeg = Vec::new();
        let encoder = JpegEncoder::new_with_quality(&mut jpeg, quality);
        image.write_with_encoder(encoder).expect("Encode the JPEG");
        crate::core::image::Handle::from_bytes(jpeg)
    };
    for (w, h) in [(1, 1), (17, 9), (192, 192), (301, 77)] {
        for quality in [30, 90, 100] {
            let jpeg = encoded(photo(w, h).into(), quality);
            let pixels = crate::raster::decode_jpeg(&jpeg).expect("Decode the JPEG");
            assert_eq!(Some(pixels), crate::raster::decode(&jpeg), "{w}x{h} {quality}");
        }
    }
    let gray = encoded(DynamicImage::from(photo(20, 20)).grayscale(), 90);
    assert!(crate::raster::decode_jpeg(&gray).is_none() && crate::raster::decode(&gray).is_some());
}

#[test]
fn a_smaller_copy_has_the_same_bytes_as_the_bilinear_filter() {
    let mut seed = 1_u32;
    for (from, to) in [
        ((192, 192), (180, 180)),
        ((192, 192), (215, 215)),
        ((192, 192), (240, 240)),
        ((192, 192), (96, 96)),
        ((96, 96), (56, 56)),
        ((300, 201), (191, 200)),
        ((193, 77), (96, 38)),
        ((64, 64), (64, 64)),
        ((5, 3), (4, 2)),
        ((3, 3), (1, 1)),
    ] {
        let mut source = Pixmap::new(from.0, from.1).expect("Create a source");
        for pixel in source.data_mut().as_chunks_mut::<4>().0 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, a] = seed.to_be_bytes();
            *pixel = [r.min(a), g.min(a), b.min(a), a];
        }
        let mut expected = Pixmap::new(to.0, to.1).expect("Create a target");
        let scale = (to.0 as f32 / from.0 as f32, to.1 as f32 / from.1 as f32);
        let paint = tiny_skia::PixmapPaint {
            blend_mode: tiny_skia::BlendMode::Source,
            quality: tiny_skia::FilterQuality::Bilinear,
            opacity: 1.0,
        };
        let scale = tiny_skia::Transform::from_scale(scale.0, scale.1);
        expected.draw_pixmap(0, 0, source.as_ref(), &paint, scale, None);
        let copy = crate::raster::shrink(&source, to.0, to.1).expect("Make a copy");
        let max_diff = copy
            .data()
            .iter()
            .zip(expected.data())
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(max_diff <= 1, "{from:?} to {to:?} max diff {max_diff}");
    }
}

#[test]
fn a_redraw_below_an_opaque_quad_gives_the_pixels_of_a_full_redraw() {
    use crate::core::renderer::{Quad, Renderer as _};
    use crate::graphics::Viewport;
    let size = Size::new(80, 60);
    let screen = Rectangle::with_size(Size::new(80., 60.));
    let panel = Rectangle::new(Point::new(10.5, 8.), Size::new(56., 44.));
    let view = Viewport::with_physical_size(size, 1.0);
    let draw = |frame: &mut Pixmap, damage: &[Rectangle]| {
        let mut renderer = crate::Renderer::new(Font::DEFAULT, Pixels(16.));
        renderer.reset(screen);
        let mut quad = |bounds, radius: f32, color: Color| {
            let border = crate::core::border::rounded(radius);
            let quad = Quad { bounds, border, ..Quad::default() };
            renderer.with_layer(screen, |renderer| renderer.fill_quad(quad, color));
        };
        quad(screen, 0., Color::from_rgb(0.9, 0.2, 0.1));
        quad(screen, 0., Color::BLACK.scale_alpha(0.6));
        quad(panel, 12., Color::from_rgb(0.1, 0.4, 0.2));
        quad(panel.shrink(15.), 4., Color::WHITE.scale_alpha(0.3));
        let _ = renderer.draw(&mut frame.as_mut(), &view, damage, Color::WHITE, false);
    };
    let mut full = Pixmap::new(80, 60).expect("frame");
    draw(&mut full, &[screen]);
    for (x, y) in (0..60).step_by(3).flat_map(|x| (0..40).step_by(3).map(move |y| (x, y))) {
        for side in [2., 9., 20.] {
            let mut part = full.clone();
            let damage = Rectangle::new(Point::new(x as f32, y as f32), Size::new(side, side));
            let old = tiny_skia::Color::from_rgba8(1, 2, 3, 255);
            crate::engine::fill(&mut part.as_mut(), damage, old);
            draw(&mut part, &[damage]);
            assert!(part == full, "{damage:?}");
        }
    }
}

#[test]
fn a_mask_blit_gives_the_same_bytes_as_a_tinted_pixmap() {
    let mut seed = 19u32;
    let mut byte = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 24) as u8
    };
    let mask: Vec<u8> = (0..16 * 8)
        .map(|i| [0, 255, byte()][i % 3])
        .collect();
    let mut frame = tiny_skia::Pixmap::new(20, 12).expect("frame");
    frame.data_mut().iter_mut().for_each(|b| *b = byte());
    let clip = Rectangle::new(Point::new(1., 2.), Size::new(18., 9.));
    for color in [[255, 255, 255], [30, 215, 96], [179, 179, 179], [12, 88, 240]] {
        let data: Vec<u8> = mask
            .iter()
            .flat_map(|&a| crate::engine::into_pixel([color[0], color[1], color[2], a]))
            .collect();
        let pixmap = tiny_skia::Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(16, 8).unwrap())
            .expect("pixmap");
        for opacity in [1.0, 0.75, 0.5, 0.2, 0.0] {
            let mut old = frame.clone();
            let mut new = frame.clone();
            super::text::blit(&mut old.as_mut(), 3, 1, (&pixmap, false), opacity, clip);
            super::text::blit_mask(&mut new.as_mut(), 3, 1, (16, 8, &mask), color, opacity, clip);
            assert!(old == new, "{color:?} {opacity}");
        }
    }
}

#[test]
fn a_turned_cover_matches_draw_pixmap_and_uses_the_cache() {
    let mut seed = 31u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 24) as u8
    };
    let mut rgba = vec![0u8; 64 * 64 * 4];
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[next(), next(), next(), 255]);
    }
    let handle = crate::core::image::Handle::from_rgba(64, 64, rgba.clone());
    let mut source = Pixmap::new(64, 64).expect("source");
    for (dst, src) in source
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(rgba.as_chunks::<4>().0)
    {
        *dst = crate::engine::into_pixel(*src);
    }
    let angle = 25f32.to_radians();
    let bounds = Rectangle::new(Point::new(40.0, 40.0), Size::new(50.0, 50.0));
    let screen = Rectangle::new(Point::ORIGIN, Size::new(140.0, 140.0));
    let item = crate::graphics::Image::Raster {
        image: crate::core::Image::new(handle).rotation(crate::core::Radians(angle)),
        bounds,
        clip_bounds: screen,
    };
    let mut pipeline = crate::raster::Pipeline::default();
    let mut got = Pixmap::new(140, 140).expect("got");
    let _ = pipeline.draw(&item, Transformation::IDENTITY, &mut got.as_mut(), screen, false);
    let mut expected = Pixmap::new(140, 140).expect("expected");
    let center = item.bounds().center();
    let transform = tiny_skia::Transform::identity()
        .post_rotate_at(angle.to_degrees(), center.x, center.y)
        .pre_translate(bounds.x, bounds.y)
        .pre_scale(bounds.width / 64.0, bounds.height / 64.0);
    let paint = tiny_skia::PixmapPaint {
        quality: tiny_skia::FilterQuality::Bilinear,
        ..Default::default()
    };
    expected.draw_pixmap(0, 0, source.as_ref(), &paint, transform, None);
    assert!(got.pixels().iter().any(|p| p.alpha() == 255));
    let max_diff = got
        .data()
        .iter()
        .zip(expected.data())
        .map(|(&a, &b)| a.abs_diff(b))
        .max()
        .unwrap_or(0);
    assert!(max_diff <= 1, "turned cover max channel diff {max_diff}");
    let clip = Rectangle::new(Point::new(50.0, 55.0), Size::new(40.0, 35.0));
    let mut part = Pixmap::new(140, 140).expect("part");
    let _ = pipeline.draw(&item, Transformation::IDENTITY, &mut part.as_mut(), clip, false);
    for (i, pixel) in part.pixels().iter().enumerate() {
        let inside = clip.contains(Point::new((i % 140) as f32, (i / 140) as f32));
        let want = if inside {
            got.pixels()[i]
        } else {
            tiny_skia::PremultipliedColorU8::TRANSPARENT
        };
        assert!(*pixel == want, "partial redraw pixel {i}");
    }
    pipeline.trim_cache(std::iter::once(&item), false);
    let mut again = Pixmap::new(140, 140).expect("again");
    let _ = pipeline.draw(&item, Transformation::IDENTITY, &mut again.as_mut(), screen, false);
    assert!(again == got, "cached turned cover stays identical");
    pipeline.trim_cache(std::iter::empty(), false);
    let mut reloaded = Pixmap::new(140, 140).expect("reloaded");
    let _ = pipeline.draw(&item, Transformation::IDENTITY, &mut reloaded.as_mut(), screen, false);
    assert!(reloaded == got, "trimmed turned cover reloads cleanly");
}

#[test]
fn a_round_cover_clips_to_a_circle_and_partial_redraws_match() {
    let rgba = [200u8, 80, 40, 255].repeat(64 * 64);
    let handle = crate::core::image::Handle::from_rgba(64, 64, rgba);
    let screen = Rectangle::new(Point::ORIGIN, Size::new(80.0, 80.0));
    let bounds = Rectangle::new(Point::new(16.0, 16.0), Size::new(48.0, 48.0));
    let item = crate::graphics::Image::Raster {
        image: crate::core::Image {
            border_radius: 24.0.into(),
            ..crate::core::Image::new(handle)
        },
        bounds,
        clip_bounds: bounds,
    };
    let mut pipeline = crate::raster::Pipeline::default();
    let mut full = Pixmap::new(80, 80).expect("full");
    full.fill(tiny_skia::Color::from_rgba8(18, 18, 18, 255));
    let bg = full.pixels()[0];
    let _ = pipeline.draw(&item, Transformation::IDENTITY, &mut full.as_mut(), screen, false);
    assert_eq!(full.pixels()[16 * 80 + 16], bg, "corner is background");
    assert_ne!(full.pixels()[40 * 80 + 40], bg, "center is cover");
    let clip = Rectangle::new(Point::new(16.0, 16.0), Size::new(24.0, 24.0));
    let mut part = Pixmap::new(80, 80).expect("part");
    part.fill(tiny_skia::Color::from_rgba8(18, 18, 18, 255));
    let _ = pipeline.draw(&item, Transformation::IDENTITY, &mut part.as_mut(), clip, false);
    for (i, pixel) in part.pixels().iter().enumerate() {
        let inside = clip.contains(Point::new((i % 80) as f32, (i / 80) as f32));
        let want = if inside { full.pixels()[i] } else { bg };
        assert!(*pixel == want, "circle partial redraw pixel {i}");
    }

    // Rectangular cover image cropped to a square circle (ContentFit::Cover).
    let mut rect_rgba = vec![0u8; 96 * 64 * 4];
    for (i, p) in rect_rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % 96, i / 96);
        p.copy_from_slice(&[(x * 2) as u8, (y * 3) as u8, 120, 255]);
    }
    let rect_handle = crate::core::image::Handle::from_rgba(96, 64, rect_rgba);
    let rect_item = crate::graphics::Image::Raster {
        image: crate::core::Image {
            border_radius: 24.0.into(),
            ..crate::core::Image::new(rect_handle)
        },
        bounds: Rectangle::new(Point::new(4.0, 16.0), Size::new(72.0, 48.0)),
        clip_bounds: bounds,
    };
    let mut rpipe = crate::raster::Pipeline::default();
    let mut rfull = Pixmap::new(80, 80).expect("rfull");
    rfull.fill(tiny_skia::Color::from_rgba8(18, 18, 18, 255));
    let _ = rpipe.draw(&rect_item, Transformation::IDENTITY, &mut rfull.as_mut(), screen, false);
    assert_eq!(rfull.pixels()[16 * 80 + 16], bg, "rect circle corner is bg");
    assert_eq!(rfull.pixels()[40 * 80 + 10], bg, "outside clip_bounds is bg");
    assert_ne!(rfull.pixels()[40 * 80 + 40], bg, "rect circle center is cover");
    let mut rpart = Pixmap::new(80, 80).expect("rpart");
    rpart.fill(tiny_skia::Color::from_rgba8(18, 18, 18, 255));
    let _ = rpipe.draw(&rect_item, Transformation::IDENTITY, &mut rpart.as_mut(), clip, false);
    for (i, pixel) in rpart.pixels().iter().enumerate() {
        let inside = clip.contains(Point::new((i % 80) as f32, (i / 80) as f32));
        let want = if inside { rfull.pixels()[i] } else { bg };
        assert!(*pixel == want, "rect circle partial redraw pixel {i}");
    }
}

#[test]
fn fast_resize_reuses_scaled_copy_and_settled_frame_matches_full_redraw() {
    let mut rgba = vec![0u8; 96 * 96 * 4];
    for (i, pixel) in rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % 96, i / 96);
        pixel.copy_from_slice(&[((x * 3) % 256) as u8, ((y * 5) % 256) as u8, 140, 255]);
    }
    let handle = crate::core::image::Handle::from_rgba(96, 96, rgba);
    let screen = Rectangle::new(Point::ORIGIN, Size::new(128.0, 128.0));
    let make = |side: f32| crate::graphics::Image::Raster {
        image: crate::core::Image {
            border_radius: 6.0.into(),
            ..crate::core::Image::new(handle.clone())
        },
        bounds: Rectangle::new(Point::new(8.0, 8.0), Size::new(side, side)),
        clip_bounds: screen,
    };
    let mut pipeline = crate::raster::Pipeline::default();
    let mut initial = Pixmap::new(128, 128).expect("initial");
    assert!(!pipeline.draw(&make(64.0), Transformation::IDENTITY, &mut initial.as_mut(), screen, false));
    pipeline.trim_cache(std::iter::once(&make(64.0)), false);

    let mut during = Pixmap::new(128, 128).expect("during");
    assert!(pipeline.draw(&make(80.0), Transformation::IDENTITY, &mut during.as_mut(), screen, true));
    assert!(during.pixels().iter().any(|p| p.alpha() == 255));
    pipeline.trim_cache(std::iter::once(&make(80.0)), true);

    let mut settled = Pixmap::new(128, 128).expect("settled");
    assert!(!pipeline.draw(&make(80.0), Transformation::IDENTITY, &mut settled.as_mut(), screen, false));
    let mut fresh = crate::raster::Pipeline::default();
    let mut expected = Pixmap::new(128, 128).expect("expected");
    assert!(!fresh.draw(&make(80.0), Transformation::IDENTITY, &mut expected.as_mut(), screen, false));
    assert!(settled == expected, "settled frame matches full bilinear redraw");

    let rotated = |side: f32| crate::graphics::Image::Raster {
        image: crate::core::Image {
            rotation: crate::core::Radians(25f32.to_radians()),
            ..crate::core::Image::new(handle.clone())
        },
        bounds: Rectangle::new(Point::new(24.0, 24.0), Size::new(side, side)),
        clip_bounds: screen,
    };
    let mut rpipe = crate::raster::Pipeline::default();
    let mut rinit = Pixmap::new(128, 128).expect("rinit");
    assert!(!rpipe.draw(&rotated(48.0), Transformation::IDENTITY, &mut rinit.as_mut(), screen, false));
    let mut rduring = Pixmap::new(128, 128).expect("rduring");
    assert!(rpipe.draw(&rotated(60.0), Transformation::IDENTITY, &mut rduring.as_mut(), screen, true));
    assert!(rduring.pixels().iter().any(|p| p.alpha() == 255));
    let mut rsettled = Pixmap::new(128, 128).expect("rsettled");
    assert!(!rpipe.draw(&rotated(60.0), Transformation::IDENTITY, &mut rsettled.as_mut(), screen, false));
    let mut rfresh = crate::raster::Pipeline::default();
    let mut rexpected = Pixmap::new(128, 128).expect("rexpected");
    assert!(!rfresh.draw(&rotated(60.0), Transformation::IDENTITY, &mut rexpected.as_mut(), screen, false));
    assert!(rsettled == rexpected, "rotated settled frame matches full redraw");
}

#[test]
fn trim_cache_retains_small_offscreen_thumbnails_and_bounds_memory() {
    let screen = Rectangle::new(Point::ORIGIN, Size::new(120.0, 120.0));
    let mut pipeline = crate::raster::Pipeline::default();
    let mut frame = Pixmap::new(120, 120).expect("frame");
    let make = |v: u8, side: f32| {
        let rgba = [v, 80, 40, 255].repeat(128 * 128);
        let handle = crate::core::image::Handle::from_rgba(128, 128, rgba);
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(side, side));
        crate::graphics::Image::Raster {
            image: crate::core::Image::new(handle),
            bounds,
            clip_bounds: bounds,
        }
    };
    let small = make(10, 40.0);
    let large = make(20, 100.0);
    let _ = pipeline.draw(&small, Transformation::IDENTITY, &mut frame.as_mut(), screen, false);
    let _ = pipeline.draw(&large, Transformation::IDENTITY, &mut frame.as_mut(), screen, false);
    pipeline.trim_cache(std::iter::empty(), false);
    let mut again = Pixmap::new(120, 120).expect("again");
    let _ = pipeline.draw(&small, Transformation::IDENTITY, &mut again.as_mut(), screen, false);
    assert_eq!(again.pixels()[0].alpha(), 255);
    for i in 0..100u8 {
        let thumb = make(i.wrapping_add(30), 64.0);
        let _ = pipeline.draw(&thumb, Transformation::IDENTITY, &mut frame.as_mut(), screen, false);
        pipeline.trim_cache(std::iter::empty(), false);
    }
    let mut check = Pixmap::new(120, 120).expect("check");
    let _ = pipeline.draw(&small, Transformation::IDENTITY, &mut check.as_mut(), screen, false);
    assert_eq!(check.pixels()[0].alpha(), 255);
}

#[test]
fn offscreen_large_covers_recycle_across_mixed_sizes_and_clear_when_idle() {
    let screen = Rectangle::new(Point::ORIGIN, Size::new(200.0, 200.0));
    let mut pipeline = crate::raster::Pipeline::default();
    let mut frame = Pixmap::new(200, 200).expect("frame");
    let make = |v: u8, side: f32, round: bool| {
        let rgba = [v, 90, 50, 255].repeat(192 * 192);
        let handle = crate::core::image::Handle::from_rgba(192, 192, rgba);
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(side, side));
        crate::graphics::Image::Raster {
            image: crate::core::Image {
                border_radius: if round { (side / 2.0).into() } else { 0.0.into() },
                ..crate::core::Image::new(handle)
            },
            bounds,
            clip_bounds: bounds,
        }
    };
    // Fill pool with smaller 100x100 covers, then stream 178x178 circles so FIFO eviction recycles them.
    for i in 0..10u8 {
        let item = make(i, 100.0, false);
        let _ = pipeline.draw(&item, Transformation::IDENTITY, &mut frame.as_mut(), screen, false);
        pipeline.trim_cache(std::iter::empty(), false);
    }
    for i in 0..12u8 {
        let item = make(i + 20, 178.0, true);
        let _ = pipeline.draw(&item, Transformation::IDENTITY, &mut frame.as_mut(), screen, false);
        pipeline.trim_cache(std::iter::empty(), false);
    }
    // Idle frames flush pooled buffers without losing correctness on subsequent draws.
    for _ in 0..35 {
        pipeline.trim_cache(std::iter::empty(), false);
    }
    let final_item = make(200, 178.0, true);
    let _ = pipeline.draw(&final_item, Transformation::IDENTITY, &mut frame.as_mut(), screen, false);
    assert_eq!(frame.pixels()[89 * 200 + 89].alpha(), 255);
}

#[test]
fn translucent_and_rounded_quads_match_partial_redraws_and_tiny_skia() {
    use crate::core::Renderer as _;
    use crate::core::renderer::Quad;
    use crate::graphics::Viewport;
    let screen = Rectangle::new(Point::ORIGIN, Size::new(80.0, 60.0));
    let area = Rectangle::new(Point::new(5.0, 7.0), Size::new(63.0, 41.0));
    for color in [
        Color::WHITE.scale_alpha(0.1),
        Color::WHITE.scale_alpha(0.3),
        Color::BLACK.scale_alpha(0.5),
        Color::from_rgba(0.2, 0.8, 0.4, 0.65),
    ] {
        let mut got = Pixmap::new(80, 60).expect("got");
        let mut want = Pixmap::new(80, 60).expect("want");
        let bg = tiny_skia::Color::from_rgba8(18, 18, 18, 255);
        got.fill(bg);
        want.fill(bg);
        let c = crate::engine::into_color(color);
        crate::engine::blend_fill(&mut got.as_mut(), area, c);
        let paint = tiny_skia::Paint {
            shader: tiny_skia::Shader::SolidColor(c),
            ..Default::default()
        };
        let rect = tiny_skia::Rect::from_xywh(area.x, area.y, area.width, area.height).unwrap();
        want.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
        let max_diff = got
            .data()
            .iter()
            .zip(want.data())
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(max_diff <= 1, "{color:?} max diff {max_diff}");
    }
    let view = Viewport::with_physical_size(Size::new(80, 60), 1.0);
    let draw = |frame: &mut Pixmap, damage: &[Rectangle]| {
        let mut renderer = crate::Renderer::new(Font::DEFAULT, Pixels(16.0));
        renderer.reset(screen);
        let mut quad = |bounds, radius: [f32; 4], color: Color| {
            let border = crate::core::Border::default().rounded(crate::core::border::Radius {
                top_left: radius[0],
                top_right: radius[1],
                bottom_right: radius[2],
                bottom_left: radius[3],
            });
            let quad = Quad { bounds, border, ..Quad::default() };
            renderer.with_layer(screen, |r| r.fill_quad(quad, color));
        };
        quad(area, [4.0; 4], Color::from_rgb8(0x1f, 0x1f, 0x1f));
        quad(
            Rectangle::new(Point::new(10.0, 12.0), Size::new(50.0, 30.0)),
            [0.0, 8.0, 4.0, 12.0],
            Color::WHITE.scale_alpha(0.1),
        );
        quad(
            Rectangle::new(Point::new(12.0, 44.0), Size::new(30.0, 15.0)),
            [10.0, 0.0, 10.0, 0.0],
            Color::from_rgb8(0x30, 0x70, 0xb0),
        );
        quad(
            Rectangle::new(Point::new(-20.0, -10.0), Size::new(12.0, 12.0)),
            [4.0; 4],
            Color::WHITE,
        );
        quad(
            Rectangle::new(Point::new(74.0, 52.0), Size::new(20.0, 16.0)),
            [4.0; 4],
            Color::WHITE.scale_alpha(0.4),
        );
        let _ = renderer.draw(&mut frame.as_mut(), &view, damage, Color::from_rgb8(18, 18, 18), false);
    };
    let mut full = Pixmap::new(80, 60).expect("full");
    draw(&mut full, &[screen]);
    assert_eq!(full.pixels()[58 * 80 + 41], full.pixels()[0]);
    assert_eq!(full.pixels()[56 * 80 + 41], full.pixels()[0]);
    for (x, y) in [(3, 5), (7, 9), (58, 10), (12, 38), (34, 50), (68, 48)] {
        let damage = Rectangle::new(Point::new(x as f32, y as f32), Size::new(11.0, 11.0));
        let mut part = full.clone();
        crate::engine::fill(&mut part.as_mut(), damage, tiny_skia::Color::from_rgba8(2, 3, 4, 255));
        draw(&mut part, &[damage]);
        assert!(part == full, "partial rounded quad mismatch at {damage:?}");
    }
    let split = Quad {
        bounds: Rectangle::new(Point::new(10.0, 10.0), Size::new(30.0, 16.0)),
        border: crate::core::Border::default().rounded(crate::core::border::Radius {
            top_left: 8.0,
            top_right: 0.0,
            bottom_right: 8.0,
            bottom_left: 0.0,
        }),
        ..Quad::default()
    };
    let mut split_frame = Pixmap::new(50, 40).expect("split");
    let bg = tiny_skia::Color::from_rgba8(18, 18, 18, 255);
    split_frame.fill(bg);
    let split_area = Rectangle::new(Point::ORIGIN, Size::new(50.0, 40.0));
    crate::engine::draw_quad(
        &split,
        &Color::WHITE.into(),
        Transformation::IDENTITY,
        &mut split_frame.as_mut(),
        split_area,
    );
    assert_eq!(split_frame.pixels()[10 * 50 + 10], split_frame.pixels()[0]);
    assert_ne!(split_frame.pixels()[10 * 50 + 39], split_frame.pixels()[0]);
    assert_ne!(split_frame.pixels()[25 * 50 + 10], split_frame.pixels()[0]);
    assert_eq!(split_frame.pixels()[25 * 50 + 39], split_frame.pixels()[0]);
    let off = Quad {
        bounds: Rectangle::new(Point::new(-20.0, 10.0), Size::new(19.0, 12.0)),
        border: crate::core::border::rounded(4.0),
        ..Quad::default()
    };
    let clip = Rectangle::new(Point::new(-1.0, 10.0), Size::new(10.0, 12.0));
    crate::engine::draw_quad(&off, &Color::WHITE.into(), Transformation::IDENTITY, &mut full.as_mut(), clip);
}

#[test]
fn zero_and_negative_sized_quads_do_not_panic() {
    use crate::core::gradient::{ColorStop, Linear};
    use crate::core::{Background, Gradient, Radians, border, renderer::Quad};
    let mut frame = Pixmap::new(64, 64).expect("frame");
    let clip = Rectangle::new(Point::ORIGIN, Size::new(64.0, 64.0));
    let grad = Background::Gradient(Gradient::Linear(
        Linear::new(Radians(0.0)).add_stops([
            ColorStop { offset: 0.0, color: Color::WHITE },
            ColorStop { offset: 1.0, color: Color::BLACK },
        ]),
    ));
    let cases = [
        (Rectangle::new(Point::new(10.5, 10.5), Size::new(0.0, 20.0)), 0.0, grad),
        (Rectangle::new(Point::new(10.5, 10.5), Size::new(20.0, 0.0)), 4.0, grad),
        (Rectangle::new(Point::new(10.0, 10.0), Size::new(-2.0, -2.0)), 4.0, Color::WHITE.into()),
        (Rectangle::new(Point::new(10.0, 10.0), Size::new(0.0, 0.0)), 4.0, Color::WHITE.into()),
    ];
    for (bounds, radius, bg) in cases {
        let quad = Quad {
            bounds,
            border: border::rounded(radius),
            ..Quad::default()
        };
        for scale in [0.5, 1.0, 1.25, 1.5, 2.0, 3.0] {
            crate::engine::draw_quad(
                &quad,
                &bg,
                Transformation::scale(scale),
                &mut frame.as_mut(),
                clip,
            );
        }
    }
}

#[test]
fn extreme_scales_rounded_quads_and_fast_blits_preserve_partial_redraw_parity() {
    use crate::core::{border, renderer::Quad};
    for scale_f in [0.5_f32, 1.25, 1.5, 2.0, 3.0] {
        let scale = Transformation::scale(scale_f);
        let screen = Rectangle::new(Point::ORIGIN, Size::new(96.0, 96.0));
        let mut bg = Pixmap::new(96, 96).expect("bg");
        bg.fill(tiny_skia::Color::from_rgba8(20, 30, 40, 255));
        for (x, y, w, h, r, a) in [
            (4.0, 4.0, 24.0, 16.0, 4.0, 1.0),
            (4.0, 4.0, 24.0, 16.0, 8.0, 0.45),
            (-4.0, 8.0, 20.0, 20.0, 6.0, 0.8),
            (8.0, 12.0, 16.0, 16.0, 8.0, 1.0),
        ] {
            let quad = Quad {
                bounds: Rectangle::new(Point::new(x, y), Size::new(w, h)),
                border: border::rounded(r),
                ..Quad::default()
            };
            let color = Color::from_rgba(0.2, 0.6, 0.9, a).into();
            let mut full = bg.clone();
            crate::engine::draw_quad(&quad, &color, scale, &mut full.as_mut(), screen);
            let clip = Rectangle::new(Point::new(10.0, 10.0), Size::new(26.0, 24.0));
            let mut part = bg.clone();
            crate::engine::draw_quad(&quad, &color, scale, &mut part.as_mut(), clip);
            for (i, pixel) in part.pixels().iter().enumerate() {
                let inside = clip.contains(Point::new((i % 96) as f32, (i / 96) as f32));
                let want = if inside { full.pixels()[i] } else { bg.pixels()[i] };
                assert_eq!(*pixel, want, "scale {scale_f} quad {quad:?} pixel {i}");
            }
        }
    }
}

#[test]
fn short_rgba_handle_decodes_to_none() {
    let handle = crate::core::image::Handle::from_rgba(4, 4, vec![255; 12]);
    assert!(crate::raster::decode(&handle).is_none());
}

#[test]
fn a_turned_cover_rounds_its_rotated_corners_and_preserves_partial_redraws() {
    let rgba = [220u8, 90, 50, 255].repeat(64 * 64);
    let handle = crate::core::image::Handle::from_rgba(64, 64, rgba);
    let angle = 25f32.to_radians();
    let bounds = Rectangle::new(Point::new(40.0, 40.0), Size::new(60.0, 60.0));
    let screen = Rectangle::new(Point::ORIGIN, Size::new(140.0, 140.0));
    let bg_color = tiny_skia::Color::from_rgba8(18, 18, 18, 255);
    let make = |radius: f32, clip_bounds: Rectangle| crate::graphics::Image::Raster {
        image: crate::core::Image {
            rotation: crate::core::Radians(angle),
            border_radius: radius.into(),
            ..crate::core::Image::new(handle.clone())
        },
        bounds,
        clip_bounds,
    };

    let mut pipeline = crate::raster::Pipeline::default();
    let mut square = Pixmap::new(140, 140).expect("square");
    square.fill(bg_color);
    let bg = square.pixels()[0];
    let _ = pipeline.draw(&make(0.0, screen), Transformation::IDENTITY, &mut square.as_mut(), screen, false);

    let mut rounded = Pixmap::new(140, 140).expect("rounded");
    rounded.fill(bg_color);
    let item = make(6.0, screen);
    let _ = pipeline.draw(&item, Transformation::IDENTITY, &mut rounded.as_mut(), screen, false);

    let center = bounds.center();
    let (sin, cos) = angle.sin_cos();
    let at = |lx: f32, ly: f32| {
        let px = (center.x + lx * cos - ly * sin).floor() as usize;
        let py = (center.y + lx * sin + ly * cos).floor() as usize;
        py * 140 + px
    };
    assert_ne!(rounded.pixels()[at(0.0, 0.0)], bg, "center is cover");
    for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let tip = at(sx * 29.0, sy * 29.0);
        assert_ne!(square.pixels()[tip], bg, "square rotated tip ({sx},{sy}) is cover");
        assert_eq!(rounded.pixels()[tip], bg, "rounded rotated tip ({sx},{sy}) is clipped");
        let inset = at(sx * 22.0, sy * 22.0);
        assert_ne!(rounded.pixels()[inset], bg, "rounded interior ({sx},{sy}) stays cover");
    }

    let tile = Rectangle::new(Point::new(0.0, 0.0), Size::new(92.0, 92.0));
    let tiled = make(4.0, tile);
    let mut full = Pixmap::new(140, 140).expect("full");
    full.fill(bg_color);
    let _ = pipeline.draw(&tiled, Transformation::IDENTITY, &mut full.as_mut(), screen, false);
    for clip in [
        Rectangle::new(Point::new(30.0, 30.0), Size::new(35.0, 35.0)),
        Rectangle::new(Point::new(50.0, 50.0), Size::new(55.0, 55.0)),
    ] {
        let mut part = Pixmap::new(140, 140).expect("part");
        part.fill(bg_color);
        let _ = pipeline.draw(&tiled, Transformation::IDENTITY, &mut part.as_mut(), clip, false);
        for (i, pixel) in part.pixels().iter().enumerate() {
            let inside = clip.contains(Point::new((i % 140) as f32, (i / 140) as f32));
            let want = if inside { full.pixels()[i] } else { bg };
            assert_eq!(*pixel, want, "turned rounded partial redraw {clip:?} pixel {i}");
        }
    }

    let resized = crate::graphics::Image::Raster {
        image: crate::core::Image {
            rotation: crate::core::Radians(angle),
            border_radius: 4.0.into(),
            ..crate::core::Image::new(handle.clone())
        },
        bounds: Rectangle::new(Point::new(36.0, 36.0), Size::new(72.0, 72.0)),
        clip_bounds: screen,
    };
    let mut during = Pixmap::new(140, 140).expect("during");
    during.fill(bg_color);
    assert!(pipeline.draw(&resized, Transformation::IDENTITY, &mut during.as_mut(), screen, true));
    let mut settled = Pixmap::new(140, 140).expect("settled");
    settled.fill(bg_color);
    assert!(!pipeline.draw(&resized, Transformation::IDENTITY, &mut settled.as_mut(), screen, false));
    let mut fresh = crate::raster::Pipeline::default();
    let mut expected = Pixmap::new(140, 140).expect("expected");
    expected.fill(bg_color);
    let _ = fresh.draw(&resized, Transformation::IDENTITY, &mut expected.as_mut(), screen, false);
    assert!(settled == expected, "settled rotated rounded cover matches full redraw");

    let mut scaled = Pixmap::new(280, 280).expect("scaled");
    scaled.fill(bg_color);
    let hi_screen = Rectangle::new(Point::ORIGIN, Size::new(280.0, 280.0));
    let _ = pipeline.draw(&item, Transformation::scale(2.0), &mut scaled.as_mut(), hi_screen, false);
    let hi_tip = ((center.y * 2.0 + (-58.0 * sin - 58.0 * cos)).floor() as usize) * 280
        + ((center.x * 2.0 + (-58.0 * cos + 58.0 * sin)).floor() as usize);
    assert_eq!(scaled.pixels()[hi_tip], bg, "2x rotated tip is clipped");
    let hi_center = (center.y as usize * 2) * 280 + (center.x as usize * 2);
    assert_ne!(scaled.pixels()[hi_center], bg, "2x rotated center is cover");
}

#[test]
fn a_partially_clipped_round_cover_decodes_once_and_matches_full_redraw() {
    let mut rgba = vec![0u8; 96 * 96 * 4];
    for (i, pixel) in rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % 96, i / 96);
        pixel.copy_from_slice(&[((x * 5) % 256) as u8, ((y * 3) % 256) as u8, 160, 255]);
    }
    let handle = crate::core::image::Handle::from_rgba(96, 96, rgba);
    let bg_color = tiny_skia::Color::from_rgba8(18, 18, 18, 255);
    let screen = Rectangle::new(Point::ORIGIN, Size::new(80.0, 120.0));
    let edge_bounds = Rectangle::new(Point::new(16.0, 50.0), Size::new(48.0, 48.0));
    let edge_clip = Rectangle::new(Point::new(16.0, 50.0), Size::new(48.0, 20.0));
    let full_bounds = Rectangle::new(Point::new(16.0, 16.0), Size::new(48.0, 48.0));
    let make = |bounds, clip_bounds| crate::graphics::Image::Raster {
        image: crate::core::Image {
            border_radius: 24.0.into(),
            ..crate::core::Image::new(handle.clone())
        },
        bounds,
        clip_bounds,
    };

    let mut reference = crate::raster::Pipeline::default();
    let mut full = Pixmap::new(80, 120).expect("full");
    full.fill(bg_color);
    let bg = full.pixels()[0];
    let _ = reference.draw(
        &make(edge_bounds, edge_bounds),
        Transformation::IDENTITY,
        &mut full.as_mut(),
        screen,
        false,
    );

    for (clip_bounds, draw_clip) in [
        (edge_clip, screen),
        (Rectangle::INFINITE, Rectangle::new(Point::ORIGIN, Size::new(80.0, 70.0))),
    ] {
        let mut pipeline = crate::raster::Pipeline::default();
        let clipped_item = make(edge_bounds, clip_bounds);
        let mut part = Pixmap::new(80, 120).expect("part");
        part.fill(bg_color);
        assert!(!pipeline.draw(&clipped_item, Transformation::IDENTITY, &mut part.as_mut(), draw_clip, false));
        assert_eq!(pipeline.decodes(&handle), 1);
        assert_eq!(pipeline.scaled_keys(&handle), vec![(48, 48, u32::MAX)]);
        for (i, pixel) in part.pixels().iter().enumerate() {
            let inside = edge_clip.contains(Point::new((i % 80) as f32, (i / 80) as f32));
            let want = if inside { full.pixels()[i] } else { bg };
            assert_eq!(*pixel, want, "clipped circle pixel {i}");
        }

        pipeline.trim_cache(std::iter::once(&clipped_item), false);
        let shown = make(full_bounds, full_bounds);
        let mut whole = Pixmap::new(80, 120).expect("whole");
        whole.fill(bg_color);
        assert!(!pipeline.draw(&shown, Transformation::IDENTITY, &mut whole.as_mut(), screen, false));
        assert_eq!(pipeline.decodes(&handle), 1, "scrolling into view reuses cached circle");
        assert_eq!(pipeline.scaled_keys(&handle), vec![(48, 48, u32::MAX)]);
    }

    let frac_bounds = Rectangle::new(Point::new(12.0, 12.0), Size::new(47.6, 47.6));
    let frac_item = crate::graphics::Image::Raster {
        image: crate::core::Image {
            border_radius: 23.8.into(),
            ..crate::core::Image::new(handle.clone())
        },
        bounds: frac_bounds,
        clip_bounds: frac_bounds,
    };
    let mut fpipe = crate::raster::Pipeline::default();
    let mut fframe = Pixmap::new(80, 80).expect("fframe");
    let _ = fpipe.draw(&frac_item, Transformation::IDENTITY, &mut fframe.as_mut(), screen, false);
    assert_eq!(fpipe.decodes(&handle), 1);
    assert_eq!(fpipe.scaled_keys(&handle), vec![(48, 48, u32::MAX)]);
}

#[test]
fn live_resize_fast_window_survives_followup_redraw_and_settles_crisply() {
    use std::time::{Duration, Instant};

    let ms = Duration::from_millis;
    let t0 = Instant::now();
    let mut state = crate::window::compositor::ResizeState::default();
    state.on_resize(t0);
    assert_eq!(state.begin_present(t0 + ms(1)), (false, false));

    let mut rgba = vec![0u8; 96 * 96 * 4];
    for (i, pixel) in rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % 96, i / 96);
        pixel.copy_from_slice(&[((x * 7) % 256) as u8, ((y * 11) % 256) as u8, 120, 255]);
    }
    let upright_handle = crate::core::image::Handle::from_rgba(96, 96, rgba.clone());
    let rotated_handle = crate::core::image::Handle::from_rgba(96, 96, rgba);
    let screen = Rectangle::new(Point::ORIGIN, Size::new(140.0, 140.0));
    let upright = |side: f32| crate::graphics::Image::Raster {
        image: crate::core::Image {
            border_radius: 6.0.into(),
            ..crate::core::Image::new(upright_handle.clone())
        },
        bounds: Rectangle::new(Point::new(8.0, 8.0), Size::new(side, side)),
        clip_bounds: screen,
    };
    let rotated = |side: f32, radius: f32| crate::graphics::Image::Raster {
        image: crate::core::Image {
            rotation: crate::core::Radians(25f32.to_radians()),
            border_radius: radius.into(),
            ..crate::core::Image::new(rotated_handle.clone())
        },
        bounds: Rectangle::new(Point::new(28.0, 28.0), Size::new(side, side)),
        clip_bounds: screen,
    };

    let mut pipeline = crate::raster::Pipeline::default();
    let mut frame = Pixmap::new(140, 140).expect("frame");
    assert!(!pipeline.draw(&upright(64.0), Transformation::IDENTITY, &mut frame.as_mut(), screen, false));
    assert!(!pipeline.draw(&rotated(48.0, 4.0), Transformation::IDENTITY, &mut frame.as_mut(), screen, false));
    pipeline.trim_cache([upright(64.0), rotated(48.0, 4.0)].iter(), false);
    assert_eq!(pipeline.decodes(&upright_handle), 1);
    assert_eq!(pipeline.decodes(&rotated_handle), 1);

    let t1 = t0 + ms(16);
    state.on_resize(t1);
    let (fast, invalidate) = state.begin_present(t1 + ms(1));
    assert_eq!((fast, invalidate), (true, false));
    let u_item = upright(80.0);
    let r_item = rotated(60.0, 6.0);
    assert!(pipeline.draw(&u_item, Transformation::IDENTITY, &mut frame.as_mut(), screen, fast));
    assert!(pipeline.draw(&r_item, Transformation::IDENTITY, &mut frame.as_mut(), screen, fast));
    state.mark_draft();
    pipeline.trim_cache([&u_item, &r_item].into_iter(), fast);

    // Follow-up redraw ~5 ms later (set_size / show_covers) must remain fast.
    let (fast, invalidate) = state.begin_present(t1 + ms(5));
    assert_eq!((fast, invalidate), (true, false));
    assert!(pipeline.draw(&u_item, Transformation::IDENTITY, &mut frame.as_mut(), screen, fast));
    assert!(pipeline.draw(&r_item, Transformation::IDENTITY, &mut frame.as_mut(), screen, fast));
    assert_eq!(pipeline.decodes(&upright_handle), 1);
    assert_eq!(pipeline.decodes(&rotated_handle), 1);
    assert_eq!(state.begin_present(t1 + ms(130)), (true, false));

    // After the 140 ms window (180 ms settle timer), fast turns off and draft invalidates once.
    let (fast, invalidate) = state.begin_present(t1 + ms(180));
    assert_eq!((fast, invalidate), (false, true));
    let mut settled_u = Pixmap::new(140, 140).expect("settled_u");
    let mut settled_r = Pixmap::new(140, 140).expect("settled_r");
    assert!(!pipeline.draw(&u_item, Transformation::IDENTITY, &mut settled_u.as_mut(), screen, fast));
    assert!(!pipeline.draw(&r_item, Transformation::IDENTITY, &mut settled_r.as_mut(), screen, fast));
    assert_eq!(state.begin_present(t1 + ms(200)), (false, false));

    let mut fresh = crate::raster::Pipeline::default();
    let mut expected_u = Pixmap::new(140, 140).expect("expected_u");
    let mut expected_r = Pixmap::new(140, 140).expect("expected_r");
    assert!(!fresh.draw(&u_item, Transformation::IDENTITY, &mut expected_u.as_mut(), screen, false));
    assert!(!fresh.draw(&r_item, Transformation::IDENTITY, &mut expected_r.as_mut(), screen, false));
    assert!(settled_u == expected_u, "settled upright cover matches full redraw");
    assert!(settled_r == expected_r, "settled rotated cover matches full redraw");
}

#[test]
fn huge_finite_rounded_bounds_do_not_overflow() {
    use crate::core::{border, renderer::Quad};

    let clip = Rectangle::new(Point::ORIGIN, Size::new(64.0, 64.0));
    let mut frame = Pixmap::new(64, 64).expect("frame");
    let cases = [
        (Rectangle::new(Point::new(10.0, 10.0), Size::new(2_147_483_648.0, 2_147_483_648.0)), 8.0),
        (Rectangle::new(Point::new(10.0, 10.0), Size::new(1e38, 1e38)), 12.0),
        (Rectangle::new(Point::new(-1e20, -1e20), Size::new(2e20, 2e20)), 16.0),
        (Rectangle::new(Point::new(10.0, 10.0), Size::new(1e38, 1e38)), 1e38),
    ];
    for (bounds, radius) in cases {
        let quad = Quad {
            bounds,
            border: border::rounded(radius),
            ..Quad::default()
        };
        for scale in [1.0, 1.5, 2.0] {
            frame.fill(tiny_skia::Color::from_rgba8(18, 18, 18, 255));
            crate::engine::draw_quad(
                &quad,
                &Color::WHITE.into(),
                Transformation::scale(scale),
                &mut frame.as_mut(),
                clip,
            );
            assert!(frame.pixels().iter().any(|p| p.red() == 255));
        }
        frame.fill(tiny_skia::Color::from_rgba8(18, 18, 18, 255));
        crate::engine::rounded(&mut frame.as_mut(), bounds, [radius; 4], clip, |pixels| {
            crate::engine::fill(pixels, clip, tiny_skia::Color::WHITE);
        });
    }
}

#[test]
fn one_sided_rounded_quad_fractional_clip_and_bad_inputs_do_not_panic() {
    use crate::core::gradient::{ColorStop, Linear};
    use crate::core::{Background, Border, Gradient, Radians, border, renderer::Quad};

    let mut frame = Pixmap::new(64, 64).expect("frame");
    let frac_clip = Rectangle::new(Point::new(0.0, 0.0), Size::new(64.0, 63.994));
    for radii in [[8.0, 8.0, 0.0, 0.0], [0.0, 0.0, 8.0, 8.0]] {
        let quad = Quad {
            bounds: Rectangle::new(Point::new(8.0, 8.0), Size::new(40.0, 40.0)),
            border: Border::default().rounded(border::Radius {
                top_left: radii[0],
                top_right: radii[1],
                bottom_right: radii[2],
                bottom_left: radii[3],
            }),
            ..Quad::default()
        };
        crate::engine::draw_quad(
            &quad,
            &Color::WHITE.into(),
            Transformation::IDENTITY,
            &mut frame.as_mut(),
            frac_clip,
        );
    }

    let bad_color = Color {
        r: f32::NAN,
        g: -0.5,
        b: 1.5,
        a: f32::INFINITY,
    };
    let converted = crate::engine::into_color(bad_color);
    assert_eq!(converted.alpha(), 0.0);

    let bad_grad = Background::Gradient(Gradient::Linear(
        Linear::new(Radians(f32::NAN)).add_stops([ColorStop {
            offset: f32::NAN,
            color: bad_color,
        }]),
    ));
    let empty_grad = Background::Gradient(Gradient::Linear(Linear::new(Radians(0.0))));

    let bad_bounds = [
        Rectangle::new(Point::new(f32::NAN, 0.0), Size::new(10.0, 10.0)),
        Rectangle::new(Point::new(0.0, f32::INFINITY), Size::new(10.0, 10.0)),
        Rectangle::new(Point::new(0.0, 0.0), Size::new(f32::INFINITY, 10.0)),
        Rectangle::new(Point::new(0.0, 0.0), Size::new(10.0, f32::NAN)),
        Rectangle::new(Point::new(1e20, 1e20), Size::new(1.0, 1.0)),
    ];
    let clip = Rectangle::new(Point::ORIGIN, Size::new(64.0, 64.0));
    for bounds in bad_bounds {
        for bg in [Background::Color(bad_color), bad_grad, empty_grad] {
            let quad = Quad {
                bounds,
                border: border::rounded(4.0).width(2.0),
                ..Quad::default()
            };
            crate::engine::draw_quad(
                &quad,
                &bg,
                Transformation::IDENTITY,
                &mut frame.as_mut(),
                clip,
            );
        }
    }
    let valid_quad = Quad {
        bounds: Rectangle::new(Point::new(4.0, 4.0), Size::new(20.0, 20.0)),
        border: border::rounded(4.0).width(2.0),
        ..Quad::default()
    };
    for bg in [Background::Color(bad_color), bad_grad, empty_grad] {
        crate::engine::draw_quad(
            &valid_quad,
            &bg,
            Transformation::IDENTITY,
            &mut frame.as_mut(),
            clip,
        );
    }
}

#[test]
fn blit_extreme_coordinates_do_not_overflow() {
    let mut frame = Pixmap::new(16, 16).expect("frame");
    let src = Pixmap::new(4, 4).expect("src");
    let mask = [255u8; 16];
    let clip = Rectangle::new(Point::ORIGIN, Size::new(16.0, 16.0));
    for (x, y) in [(i32::MAX, 0), (0, i32::MAX), (i32::MIN, 0), (0, i32::MIN)] {
        super::text::blit(&mut frame.as_mut(), x, y, (&src, false), 1.0, clip);
        super::text::blit_mask(
            &mut frame.as_mut(),
            x,
            y,
            (4, 4, &mask),
            [255, 255, 255],
            1.0,
            clip,
        );
    }
}

#[test]
fn damage_rects_clamp_to_bounds_and_reject_invalid_inputs() {
    use crate::window::compositor::damage_rects;

    let size = Size::new(100, 80);
    let areas = [
        Rectangle::new(Point::new(-5.0, -2.5), Size::new(15.2, 10.0)),
        Rectangle::new(Point::new(90.0, 70.0), Size::new(50.0, 50.0)),
        Rectangle::new(Point::new(-20.0, 10.0), Size::new(5.0, 10.0)),
        Rectangle::new(Point::new(10.0, 10.0), Size::new(0.0, 10.0)),
    ];
    let got: Vec<_> = damage_rects(&areas, size)
        .expect("clamped rects")
        .into_iter()
        .map(|r| (r.x, r.y, r.width.get(), r.height.get()))
        .collect();
    assert_eq!(got, [(0, 0, 11, 8), (90, 70, 10, 10)]);
    for invalid in [
        Rectangle::new(Point::new(f32::NAN, 0.0), Size::new(10.0, 10.0)),
        Rectangle::new(Point::new(0.0, f32::INFINITY), Size::new(10.0, 10.0)),
        Rectangle::new(Point::new(0.0, 0.0), Size::new(-1.0, 10.0)),
        Rectangle::new(Point::new(0.0, 0.0), Size::new(10.0, f32::NAN)),
    ] {
        assert!(damage_rects(&[invalid], size).is_none());
    }
    let valid = [Rectangle::new(Point::ORIGIN, Size::new(10.0, 10.0))];
    assert!(damage_rects(&valid, Size::new(u32::MAX, 80)).is_none());
    assert!(damage_rects(&valid, Size::new(100, u32::MAX)).is_none());
    assert!(damage_rects(&[], size).is_some_and(|r| r.is_empty()));
    let offscreen = [
        Rectangle::new(Point::new(-20.0, 10.0), Size::new(5.0, 10.0)),
        Rectangle::new(Point::new(10.0, 10.0), Size::new(0.0, 10.0)),
    ];
    assert!(damage_rects(&offscreen, size).is_some_and(|r| r.is_empty()));
}

#[test]
fn subpixel_flat_rounded_quads_match_partial_redraws_and_edges() {
    use crate::core::{Border, border, renderer::Quad};

    let bg = tiny_skia::Color::from_rgba8(18, 18, 18, 255);
    let screen = Rectangle::new(Point::ORIGIN, Size::new(96.0, 96.0));
    let cases = [
        (Rectangle::new(Point::new(12.3, 14.7), Size::new(47.4, 33.6)), [6.0; 4], 1.0, 1.0),
        (Rectangle::new(Point::new(5.5, 8.25), Size::new(24.5, 16.5)), [6.0, 0.0, 4.0, 8.0], 0.45, 1.25),
        (Rectangle::new(Point::new(10.3, 10.3), Size::new(0.4, 12.0)), [0.0; 4], 1.0, 1.0),
        (Rectangle::new(Point::new(7.4, 9.6), Size::new(38.2, 26.8)), [0.0; 4], 0.6, 1.5),
    ];
    for (bounds, r, alpha, scale_f) in cases {
        let quad = Quad {
            bounds,
            border: Border::default().rounded(border::Radius {
                top_left: r[0],
                top_right: r[1],
                bottom_right: r[2],
                bottom_left: r[3],
            }),
            ..Quad::default()
        };
        let color = Color::from_rgba(0.25, 0.75, 0.5, alpha).into();
        let scale = Transformation::scale(scale_f);
        let mut full = Pixmap::new(96, 96).expect("full");
        full.fill(bg);
        crate::engine::draw_quad(&quad, &color, scale, &mut full.as_mut(), screen);
        assert!(full.pixels().iter().any(|&p| p != full.pixels()[0]));

        let clip = Rectangle::new(Point::new(10.0, 12.0), Size::new(37.0, 29.0));
        let mut part = Pixmap::new(96, 96).expect("part");
        part.fill(bg);
        crate::engine::draw_quad(&quad, &color, scale, &mut part.as_mut(), clip);
        for (i, &pixel) in part.pixels().iter().enumerate() {
            let inside = clip.contains(Point::new((i % 96) as f32, (i / 96) as f32));
            let want = if inside { full.pixels()[i] } else { part.pixels()[0] };
            assert_eq!(pixel, want, "subpixel quad {bounds:?} pixel {i}");
        }
    }
}

#[test]
fn circle_fast_path_tolerates_one_pixel_rounding_wobble() {
    let rgba = [210u8, 90, 50, 255].repeat(200 * 200);
    let handle = crate::core::image::Handle::from_rgba(200, 200, rgba);
    let screen = Rectangle::new(Point::ORIGIN, Size::new(220.0, 220.0));
    let mut pipeline = crate::raster::Pipeline::default();
    let mut frame = Pixmap::new(220, 220).expect("frame");
    for (x, y) in [(12.4, 12.2), (12.4, 12.6), (12.6, 12.2)] {
        let bounds = Rectangle::new(Point::new(x, y), Size::new(168.6, 168.6));
        let item = crate::graphics::Image::Raster {
            image: crate::core::Image {
                border_radius: 84.3.into(),
                ..crate::core::Image::new(handle.clone())
            },
            bounds,
            clip_bounds: bounds,
        };
        assert!(!pipeline.draw(&item, Transformation::IDENTITY, &mut frame.as_mut(), screen, false));
    }
    assert_eq!(pipeline.decodes(&handle), 1, "1 px wobble must not re-decode");
    assert_eq!(pipeline.scaled_keys(&handle), vec![(169, 169, u32::MAX)]);

    // Rectangular Cover image cropped to a circular clip with 1 px wobble.
    let rect_rgba = [60u8, 160, 220, 255].repeat(120 * 80);
    let rect_handle = crate::core::image::Handle::from_rgba(120, 80, rect_rgba);
    let mut rpipe = crate::raster::Pipeline::default();
    let rect_item = crate::graphics::Image::Raster {
        image: crate::core::Image {
            border_radius: 23.8.into(),
            ..crate::core::Image::new(rect_handle.clone())
        },
        bounds: Rectangle::new(Point::new(4.0, 12.6), Size::new(71.4, 47.6)),
        clip_bounds: Rectangle::new(Point::new(16.2, 12.6), Size::new(47.6, 47.6)),
    };
    let mut full = Pixmap::new(100, 100).expect("full");
    full.fill(tiny_skia::Color::from_rgba8(18, 18, 18, 255));
    let bg = full.pixels()[0];
    let _ = rpipe.draw(
        &rect_item,
        Transformation::IDENTITY,
        &mut full.as_mut(),
        Rectangle::new(Point::ORIGIN, Size::new(100.0, 100.0)),
        false,
    );
    assert_eq!(rpipe.decodes(&rect_handle), 1);
    assert_eq!(rpipe.scaled_keys(&rect_handle), vec![(48, 48, u32::MAX)]);
    assert_eq!(full.pixels()[13 * 100 + 16], bg);
    assert_ne!(full.pixels()[36 * 100 + 40], bg);
}

#[test]
fn clip_rect_and_blend_over_cover_bounds_and_channel_math() {
    let mut frame = Pixmap::new(16, 12).expect("frame");
    let clip = Rectangle::new(Point::new(2.0, 3.0), Size::new(10.0, 6.0));
    assert_eq!(
        crate::engine::clip_rect(&frame.as_mut(), 0, 0, 16, 12, clip),
        Some((2, 12, 3, 9))
    );
    assert_eq!(crate::engine::clip_rect(&frame.as_mut(), 4, 4, 0, 4, clip), None);
    assert_eq!(crate::engine::clip_rect(&frame.as_mut(), 4, 4, 4, -1, clip), None);
    assert_eq!(crate::engine::clip_rect(&frame.as_mut(), i32::MAX, 0, 4, 4, clip), None);
    assert_eq!(crate::engine::clip_rect(&frame.as_mut(), i32::MIN, 0, 4, 4, clip), None);

    let base = [40, 80, 120, 200];
    let mut dst = base;
    crate::engine::blend_over(&mut dst, [10, 20, 30, 0], 256);
    assert_eq!(dst, base);
    crate::engine::blend_over(&mut dst, [10, 20, 30, 255], 256);
    assert_eq!(dst, [10, 20, 30, 255]);
    for scale in [256u32, 128, 64, 0] {
        let mut got = base;
        let src = [60, 100, 140, 180];
        crate::engine::blend_over(&mut got, src, scale);
        let keep = 255 - ((u32::from(src[3]) * scale) >> 8);
        let want: [u8; 4] = std::array::from_fn(|k| {
            let over = (u32::from(base[k]) * keep + 255) >> 8;
            (((u32::from(src[k]) * scale) >> 8) + over).min(255) as u8
        });
        assert_eq!(got, want, "scale {scale}");
    }
}

#[test]
fn surface_reset_and_fail_clear_size_and_frame_history() {
    use crate::graphics::compositor::SurfaceError;
    use crate::window::compositor::{ResizeState, Surface};
    use std::collections::VecDeque;
    use std::sync::Arc;

    let mut surface = Surface {
        window: None,
        frames: VecDeque::from([(Color::BLACK, 1.0, Arc::from([]))]),
        max_age: 2,
        x11: false,
        wayland: true,
        size: (800, 600),
        resize: ResizeState::default(),
    };
    surface.reset();
    assert_eq!(surface.size, (0, 0));
    assert!(surface.frames.is_empty());

    for err in [SurfaceError::Lost, SurfaceError::Outdated] {
        surface.size = (640, 480);
        surface.frames.push_front((Color::WHITE, 2.0, Arc::from([])));
        assert_eq!(surface.fail(err.clone()), Err(err));
        assert_eq!(surface.size, (0, 0));
        assert!(surface.frames.is_empty());
    }
}

#[test]
fn blit_scaled_fast_opaque_and_translucent_preserve_partial_redraws() {
    let mut rgba = vec![0u8; 64 * 64 * 4];
    for (i, p) in rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % 64, i / 64);
        p.copy_from_slice(&[((x * 4) % 256) as u8, ((y * 4) % 256) as u8, 180, 255]);
    }
    let handle = crate::core::image::Handle::from_rgba(64, 64, rgba);
    let screen = Rectangle::new(Point::ORIGIN, Size::new(128.0, 128.0));
    let mut pipeline = crate::raster::Pipeline::default();
    let base = crate::graphics::Image::Raster {
        image: crate::core::Image::new(handle.clone()),
        bounds: Rectangle::new(Point::new(8.0, 8.0), Size::new(48.0, 48.0)),
        clip_bounds: screen,
    };
    let mut seed = Pixmap::new(128, 128).expect("seed");
    assert!(!pipeline.draw(&base, Transformation::IDENTITY, &mut seed.as_mut(), screen, false));

    for opacity in [1.0_f32, 0.5_f32, 0.0_f32] {
        let upscaled = crate::graphics::Image::Raster {
            image: crate::core::Image::new(handle.clone()).opacity(opacity),
            bounds: Rectangle::new(Point::new(8.0, 8.0), Size::new(91.0, 91.0)),
            clip_bounds: screen,
        };
        let mut full = Pixmap::new(128, 128).expect("full");
        full.fill(tiny_skia::Color::from_rgba8(20, 30, 40, 255));
        let bg = full.pixels()[0];
        assert!(pipeline.draw(&upscaled, Transformation::IDENTITY, &mut full.as_mut(), screen, true));
        let clip = Rectangle::new(Point::new(15.0, 17.0), Size::new(53.0, 49.0));
        let mut part = Pixmap::new(128, 128).expect("part");
        part.fill(tiny_skia::Color::from_rgba8(20, 30, 40, 255));
        assert!(pipeline.draw(&upscaled, Transformation::IDENTITY, &mut part.as_mut(), clip, true));
        for (i, &pixel) in part.pixels().iter().enumerate() {
            let inside = clip.contains(Point::new((i % 128) as f32, (i / 128) as f32));
            let want = if inside { full.pixels()[i] } else { bg };
            assert_eq!(pixel, want, "opacity {opacity} pixel {i}");
        }
    }
}

#[test]
fn blit_circle_matches_text_blit_across_radii_clips_and_opacities() {
    for side in [1u32, 2, 3, 7, 16, 48, 178] {
        let mut img = Pixmap::new(side, side).expect("img");
        for (i, p) in img.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i as u32 % side, i as u32 / side);
            let a = if (x + y) % 5 == 0 { 200 } else { 255 };
            let r = ((x * 7 + y * 3) % (a + 1)) as u8;
            let g = ((x * 5 + y * 11) % (a + 1)) as u8;
            let b = ((x * 13 + y * 2) % (a + 1)) as u8;
            *p = [b, g, r, a as u8];
        }
        let mut opaque_img = Pixmap::new(side, side).expect("opaque_img");
        for (i, p) in opaque_img.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *p = [(i * 3) as u8, (i * 7) as u8, (i * 11) as u8, 255];
        }
        // Apply circle mask via public pipeline helper by round-tripping through mask_circle_for_test.
        crate::raster::mask_circle(&mut img);
        crate::raster::mask_circle(&mut opaque_img);

        let fw = (side + 20).max(32);
        let fh = (side + 20).max(32);
        let mut base = Pixmap::new(fw, fh).expect("base");
        base.fill(tiny_skia::Color::from_rgba8(18, 24, 30, 255));
        for (src, opaque) in [(&opaque_img, true), (&img, false)] {
            for opacity in [1.0_f32, 0.6_f32, 0.0_f32] {
                for (dx, dy, clip) in [
                    (10, 10, Rectangle::new(Point::ORIGIN, Size::new(fw as f32, fh as f32))),
                    (-3, -2, Rectangle::new(Point::ORIGIN, Size::new(fw as f32, fh as f32))),
                    (10, 10, Rectangle::new(Point::new(12.0, 11.0), Size::new(side as f32 / 2.0 + 3.0, side as f32 / 2.0 + 2.0))),
                ] {
                    let mut got = base.clone();
                    let mut want = base.clone();
                    crate::raster::blit_circle(&mut got.as_mut(), dx, dy, (src, opaque), opacity, clip);
                    crate::text::blit(&mut want.as_mut(), dx, dy, (src, false), opacity, clip);
                    assert_eq!(got.data(), want.data(), "side={side} opaque={opaque} opacity={opacity} clip={clip:?}");
                }
            }
        }
    }
}
