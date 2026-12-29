use std::sync::Arc;

pub use tiny_skia::Color;
use tiny_skia::{Paint, Pixmap, Shader};

use crate::buttons::ButtonKind;

// https://gitlab.gnome.org/GNOME/gtk/-/blob/1bf88f1d81043fd99740e2f91e56ade7ede7303b/gtk/gtkwindow.c#L165
pub(crate) const RESIZE_HANDLE_SIZE: u32 = 12;
// https://gitlab.gnome.org/GNOME/gtk/-/blob/1bf88f1d81043fd99740e2f91e56ade7ede7303b/gtk/gtkwindow.c#L166
pub(crate) const RESIZE_HANDLE_CORNER_SIZE: u32 = 24;
pub(crate) const BORDER_SIZE: u32 = crate::shadow::SHADOW_SIZE + VISIBLE_BORDER_SIZE;
pub(crate) const HEADER_SIZE: u32 = 35;
pub(crate) const CORNER_RADIUS: u32 = 10;
pub(crate) const VISIBLE_BORDER_SIZE: u32 = 1;

#[derive(Debug, Clone, Default)]
pub(crate) struct ButtonSprite {
    pub(crate) s1: Option<Arc<Pixmap>>,
    pub(crate) s2: Option<Arc<Pixmap>>,
}

impl ButtonSprite {
    pub(crate) fn pick(&self, scale: f32) -> Option<(&Pixmap, f32)> {
        if scale >= 2.0 {
            if let Some(p) = self.s2.as_deref() {
                return Some((p, scale / 2.0));
            }
            self.s1.as_deref().map(|p| (p, scale))
        } else {
            if let Some(p) = self.s1.as_deref() {
                return Some((p, scale));
            }
            self.s2.as_deref().map(|p| (p, scale / 2.0))
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq)]
pub(crate) struct ButtonMetrics {
    pub(crate) size: f32,
    pub(crate) spacing: f32,
    pub(crate) edge_margin: f32,
}

impl Default for ButtonMetrics {
    fn default() -> Self {
        Self::adwaita()
    }
}

impl ButtonMetrics {
    pub(crate) const fn adwaita() -> Self {
        Self {
            size: 24.0,
            spacing: 8.0,
            edge_margin: 8.0,
        }
    }

    pub(crate) fn hit_width(self) -> f32 {
        self.size.max(20.0).min(self.size + self.spacing)
    }

    pub(crate) fn hit_height(self) -> f32 {
        self.size.max(24.0).min(HEADER_SIZE as f32)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ButtonStyle {
    pub(crate) idle_bg: Option<Color>,
    pub(crate) hover_bg: Option<Color>,
    pub(crate) active_bg: Option<Color>,
    pub(crate) icon: Option<Color>,
    pub(crate) hover_icon: Option<Color>,
    pub(crate) active_icon: Option<Color>,
    pub(crate) idle_sprite: ButtonSprite,
    pub(crate) hover_sprite: ButtonSprite,
    pub(crate) active_sprite: ButtonSprite,
}

/// The color theme to use with the decorations frame.
#[derive(Debug, Clone)]
pub struct ColorTheme {
    pub active: ColorMap,
    pub inactive: ColorMap,
    pub(crate) corner_radius: u32,
    pub(crate) button_metrics: ButtonMetrics,
}

impl ColorTheme {
    /// Automatically choose between light & dark themes based on:
    /// * dbus org.freedesktop.portal.Settings
    ///   <https://flatpak.github.io/xdg-desktop-portal/#gdbus-interface-org-freedesktop-portal-Settings>
    pub fn auto() -> Self {
        match crate::config::prefer_dark() {
            true => Self::dark(),
            false => Self::light(),
        }
    }

    /// Predefined light variant, overlaid with active GTK CSS theme if present.
    pub fn light() -> Self {
        crate::gtk_css::resolved_theme(false)
    }

    /// Predefined dark variant, overlaid with active GTK CSS theme if present.
    pub fn dark() -> Self {
        crate::gtk_css::resolved_theme(true)
    }

    pub(crate) fn adwaita_light() -> Self {
        Self {
            active: ColorMap {
                headerbar: Color::from_rgba8(235, 235, 235, 255),
                button_idle: Color::from_rgba8(216, 216, 216, 255),
                button_hover: Color::from_rgba8(207, 207, 207, 255),
                button_icon: Color::from_rgba8(42, 42, 42, 255),
                border_color: Color::from_rgba8(220, 220, 220, 255),
                font_color: Color::from_rgba8(47, 47, 47, 255),
                buttons: Default::default(),
            },
            inactive: ColorMap {
                headerbar: Color::from_rgba8(250, 250, 250, 255),
                button_idle: Color::from_rgba8(240, 240, 240, 255),
                button_hover: Color::from_rgba8(216, 216, 216, 255),
                button_icon: Color::from_rgba8(148, 148, 148, 255),
                border_color: Color::from_rgba8(220, 220, 220, 255),
                font_color: Color::from_rgba8(150, 150, 150, 255),
                buttons: Default::default(),
            },
            corner_radius: CORNER_RADIUS,
            button_metrics: ButtonMetrics::adwaita(),
        }
    }

    pub(crate) fn adwaita_dark() -> Self {
        Self {
            active: ColorMap {
                headerbar: Color::from_rgba8(48, 48, 48, 255),
                button_idle: Color::from_rgba8(69, 69, 69, 255),
                button_hover: Color::from_rgba8(79, 79, 79, 255),
                button_icon: Color::from_rgba8(255, 255, 255, 255),
                border_color: Color::from_rgba8(58, 58, 58, 255),
                font_color: Color::from_rgba8(255, 255, 255, 255),
                buttons: Default::default(),
            },
            inactive: ColorMap {
                headerbar: Color::from_rgba8(36, 36, 36, 255),
                button_idle: Color::from_rgba8(47, 47, 47, 255),
                button_hover: Color::from_rgba8(57, 57, 57, 255),
                button_icon: Color::from_rgba8(144, 144, 144, 255),
                border_color: Color::from_rgba8(58, 58, 58, 255),
                font_color: Color::from_rgba8(144, 144, 144, 255),
                buttons: Default::default(),
            },
            corner_radius: CORNER_RADIUS,
            button_metrics: ButtonMetrics::adwaita(),
        }
    }

    pub(crate) fn for_state(&self, active: bool) -> &ColorMap {
        if active { &self.active } else { &self.inactive }
    }
}

impl Default for ColorTheme {
    fn default() -> Self {
        Self::auto()
    }
}

/// The color map for various decorcation parts.
#[derive(Debug, Clone)]
pub struct ColorMap {
    pub headerbar: Color,
    pub button_idle: Color,
    pub button_hover: Color,
    pub button_icon: Color,
    pub border_color: Color,
    pub font_color: Color,
    pub(crate) buttons: [ButtonStyle; 3],
}

impl ColorMap {
    pub(crate) fn headerbar_paint(&self) -> Paint<'_> {
        Paint {
            shader: Shader::SolidColor(self.headerbar),
            anti_alias: true,
            ..Default::default()
        }
    }

    pub(crate) fn button_style(&self, kind: ButtonKind) -> &ButtonStyle {
        &self.buttons[crate::gtk_css::kind_index(kind)]
    }

    pub(crate) fn border_paint(&self) -> Paint<'_> {
        Paint {
            shader: Shader::SolidColor(self.border_color),
            ..Default::default()
        }
    }
}
