use super::text::Pipeline;
use crate::core::alignment::Vertical;
use crate::core::text::{Alignment, Paragraph as _};
use crate::core::{Color, Font, Pixels, Point, Rectangle, Size, Text as CoreText, Transformation};
use crate::graphics::text::{Paragraph, font_system};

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
    assert_eq!(Layer::changes(&old, &new), [hover.bounds]);
    assert_eq!(Layer::changes(&new, &old), [hover.bounds]);
    let changed = [a.clone(), layer(20., Color::BLACK), c.clone()];
    assert_eq!(Layer::changes(&old, &changed), [b.bounds; 2]);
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
