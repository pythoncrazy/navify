use ab_glyph::{point, Font, FontRef, ScaleFont};
use tiny_skia::{Color, Pixmap, PremultipliedColorU8};

const FONT: &[u8] = include_bytes!("../../../assets/fonts/Figtree-Medium.ttf");

#[derive(Debug, Default)]
pub struct TitleText {
    key: Option<(u32, Color)>,
    pixmap: Option<Pixmap>,
}

impl TitleText {
    pub fn invalidate(&mut self) {
        self.key = None;
    }

    pub fn pixmap(&mut self, title: &str, scale: u32, color: Color) -> Option<&Pixmap> {
        if self.key != Some((scale, color)) {
            self.pixmap = Self::render(title, scale, color);
            self.key = Some((scale, color));
        }
        self.pixmap.as_ref()
    }

    fn render(title: &str, scale: u32, color: Color) -> Option<Pixmap> {
        let font = FontRef::try_from_slice(FONT).expect("the bundled title font");
        let font = font.as_scaled(16. * scale as f32);

        let mut caret = point(0.0, font.ascent());
        let mut previous = None;
        let glyphs: Vec<_> = title
            .chars()
            .filter(|c| !c.is_control())
            .map(|c| {
                let mut glyph = font.scaled_glyph(c);
                if let Some(id) = previous {
                    caret.x += font.kern(id, glyph.id);
                }
                glyph.position = caret;
                previous = Some(glyph.id);
                caret.x += font.h_advance(glyph.id);
                glyph
            })
            .collect();
        let last_glyph = glyphs.last()?;
        // + 2 because ab_glyph likes to draw outside of its area,
        // so we add 1px border around the pixmap
        let width = (last_glyph.position.x + font.h_advance(last_glyph.id)).ceil() as u32 + 2;
        let height = font.height().ceil() as u32 + 2;

        let mut pixmap = Pixmap::new(width, height)?;

        let pixels = pixmap.pixels_mut();

        for glyph in glyphs {
            if let Some(outline) = font.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                let left = bounds.min.x as u32;
                let top = bounds.min.y as u32;
                outline.draw(|x, y, c| {
                    // `ab_glyph` may return values greater than 1.0, but they are defined to be
                    // same as 1.0. For our purposes, we need to constrain this value.
                    let c = c.min(1.0);

                    // offset the index by 1, so it is in the center of the pixmap
                    let p_idx = (top + y + 1) * width + (left + x + 1);
                    let Some(pixel) = pixels.get_mut(p_idx as usize) else {
                        log::warn!("Ignoring out of range pixel (pixel id: {p_idx}");
                        return;
                    };

                    let old_alpha_u8 = pixel.alpha();

                    let new_alpha = c + (old_alpha_u8 as f32 / 255.0);
                    if let Some(px) = PremultipliedColorU8::from_rgba(
                        (color.red() * new_alpha * 255.0) as _,
                        (color.green() * new_alpha * 255.0) as _,
                        (color.blue() * new_alpha * 255.0) as _,
                        (new_alpha * 255.0) as _,
                    ) {
                        *pixel = px;
                    }
                })
            }
        }

        Some(pixmap)
    }
}
