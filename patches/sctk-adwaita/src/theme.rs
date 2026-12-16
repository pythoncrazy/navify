pub use tiny_skia::Color;
use tiny_skia::{Paint, Shader};

// https://gitlab.gnome.org/GNOME/gtk/-/blob/1bf88f1d81043fd99740e2f91e56ade7ede7303b/gtk/gtkwindow.c#L165
pub(crate) const RESIZE_HANDLE_SIZE: u32 = 12;
// https://gitlab.gnome.org/GNOME/gtk/-/blob/1bf88f1d81043fd99740e2f91e56ade7ede7303b/gtk/gtkwindow.c#L166
pub(crate) const RESIZE_HANDLE_CORNER_SIZE: u32 = 24;
pub(crate) const BORDER_SIZE: u32 = crate::shadow::SHADOW_SIZE + VISIBLE_BORDER_SIZE;
pub(crate) const CORNER_RADIUS: u32 = 10;
pub(crate) const VISIBLE_BORDER_SIZE: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Metrics {
    pub header: u32,
    pub button: (f32, f32),
    pub button_top: f32,
    pub inset: (f32, f32),
    pub spacing: f32,
}

pub(crate) const ADWAITA: Metrics =
    Metrics { header: 35, button: (24., 24.), button_top: 5., inset: (5., 5.), spacing: 13. };

pub(crate) fn metrics() -> Metrics {
    crate::gtk::settings().map_or(ADWAITA, |s| s.metrics)
}

pub(crate) fn header_size() -> u32 {
    metrics().header
}

#[derive(Debug, Clone)]
pub struct ColorTheme {
    pub active: ColorMap,
    pub inactive: ColorMap,
}

impl ColorTheme {
    pub fn auto() -> Self {
        if crate::config::prefer_dark() { Self::dark() } else { Self::light() }
    }

    pub fn light() -> Self {
        Self {
            active: ColorMap::gray([235, 216, 207, 42, 220, 47]),
            inactive: ColorMap::gray([250, 240, 216, 148, 220, 150]),
        }
    }

    pub fn dark() -> Self {
        Self {
            active: ColorMap::gray([48, 69, 79, 255, 58, 255]),
            inactive: ColorMap::gray([36, 47, 57, 144, 58, 144]),
        }
    }

    pub(crate) fn for_state(&self, active: bool) -> &ColorMap {
        if active { &self.active } else { &self.inactive }
    }
}

#[derive(Debug, Clone)]
pub struct ColorMap {
    pub headerbar: Color,
    pub button_idle: Color,
    pub button_hover: Color,
    pub button_icon: Color,
    pub border_color: Color,
    pub font_color: Color,
}

impl ColorMap {
    fn gray([bar, idle, hover, icon, border, font]: [u8; 6]) -> Self {
        let gray = |x| Color::from_rgba8(x, x, x, 255);
        Self {
            headerbar: gray(bar),
            button_idle: gray(idle),
            button_hover: gray(hover),
            button_icon: gray(icon),
            border_color: gray(border),
            font_color: gray(font),
        }
    }
}

pub(crate) fn paint(color: Color) -> Paint<'static> {
    Paint { shader: Shader::SolidColor(color), ..Default::default() }
}
