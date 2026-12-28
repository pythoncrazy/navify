use tiny_skia::{Color, Pixmap};

#[cfg(feature = "ab_glyph")]
mod ab_glyph_renderer;

#[cfg(not(feature = "ab_glyph"))]
mod dumb;

#[derive(Debug)]
pub struct TitleText {
    #[cfg(feature = "ab_glyph")]
    imp: ab_glyph_renderer::AbGlyphTitleText,
    #[cfg(not(feature = "ab_glyph"))]
    imp: dumb::DumbTitleText,
}

impl TitleText {
    pub fn new(color: Color) -> Option<Self> {
        #[cfg(feature = "ab_glyph")]
        return Some(Self {
            imp: ab_glyph_renderer::AbGlyphTitleText::new(color),
        });

        #[cfg(not(feature = "ab_glyph"))]
        {
            let _ = color;
            None
        }
    }

    pub fn update_scale(&mut self, scale: u32) {
        self.imp.update_scale(scale)
    }

    pub fn update_title(&mut self, title: impl Into<String>) {
        self.imp.update_title(title)
    }

    pub fn update_color(&mut self, color: Color) {
        self.imp.update_color(color)
    }

    pub fn pixmap(&self) -> Option<&Pixmap> {
        self.imp.pixmap()
    }
}
