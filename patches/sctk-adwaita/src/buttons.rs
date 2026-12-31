use log::{debug, warn};
use smithay_client_toolkit::reexports::csd_frame::{WindowManagerCapabilities, WindowState};
use tiny_skia::{
    FillRule, FilterQuality, Paint, PathBuilder, PixmapMut, PixmapPaint, Rect, Shader, Stroke,
    Transform,
};

use crate::{
    Location, SkiaResult,
    theme::{ButtonMetrics, ColorMap, HEADER_SIZE},
};

#[derive(Debug)]
pub(crate) struct Buttons {
    // Sorted by order vec of buttons for the left and right sides
    buttons_left: Vec<Button>,
    buttons_right: Vec<Button>,
    layout_config: Option<(String, String)>,
    metrics: ButtonMetrics,
}

type ButtonLayout = (Vec<Button>, Vec<Button>);

impl Default for Buttons {
    fn default() -> Self {
        let (buttons_left, buttons_right) = Buttons::get_default_buttons_layout();

        Self {
            buttons_left,
            buttons_right,
            layout_config: None,
            metrics: ButtonMetrics::adwaita(),
        }
    }
}

impl Buttons {
    pub fn new(layout_config: Option<(String, String)>, metrics: ButtonMetrics) -> Self {
        match Buttons::parse_button_layout(layout_config.clone()) {
            Some((buttons_left, buttons_right)) => Self {
                buttons_left,
                buttons_right,
                layout_config,
                metrics,
            },
            _ => Self {
                metrics,
                ..Self::default()
            },
        }
    }

    pub fn set_metrics(&mut self, metrics: ButtonMetrics) {
        self.metrics = metrics;
    }

    /// Rearrange the buttons symmetrically within `[margin_h, margin_h + width]`.
    pub fn arrange(&mut self, width: u32, margin_h: f32) {
        let mut left_x = margin_h + self.metrics.edge_margin;
        let mut right_x = margin_h + width as f32 - self.metrics.edge_margin;

        for button in &mut self.buttons_left {
            button.offset = left_x;
            left_x += self.metrics.size + self.metrics.spacing;
        }

        for button in &mut self.buttons_right {
            right_x -= self.metrics.size;
            button.offset = right_x;
            right_x -= self.metrics.spacing;
        }
    }

    /// Find the coordinate of the button.
    pub fn find_button(&self, x: f64, y: f64) -> Location {
        let x = x as f32;
        let y = y as f32;
        let buttons = self.buttons_left.iter().chain(self.buttons_right.iter());

        for button in buttons {
            if button.contains(x, y, self.metrics) {
                return Location::Button(button.kind);
            }
        }

        Location::Head
    }

    pub fn update_wm_capabilities(&mut self, wm_capabilites: WindowManagerCapabilities) {
        let supports_maximize = wm_capabilites.contains(WindowManagerCapabilities::MAXIMIZE);
        let supports_minimize = wm_capabilites.contains(WindowManagerCapabilities::MINIMIZE);

        self.update_buttons(supports_maximize, supports_minimize);
    }

    pub fn update_buttons(&mut self, supports_maximize: bool, supports_minimize: bool) {
        let is_supported = |button: &Button| match button.kind {
            ButtonKind::Close => true,
            ButtonKind::Maximize => supports_maximize,
            ButtonKind::Minimize => supports_minimize,
        };

        let (buttons_left, buttons_right) =
            Buttons::parse_button_layout(self.layout_config.clone())
                .unwrap_or_else(Buttons::get_default_buttons_layout);

        self.buttons_left = buttons_left.into_iter().filter(is_supported).collect();
        self.buttons_right = buttons_right.into_iter().filter(is_supported).collect();
    }

    pub fn right_buttons_start_x(&self) -> Option<f32> {
        self.buttons_right.last().map(|button| button.x())
    }

    pub fn left_buttons_end_x(&self) -> Option<f32> {
        self.buttons_left
            .last()
            .map(|button| button.end_x(self.metrics))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        start_x: f32,
        end_x: f32,
        scale: f32,
        colors: &ColorMap,
        mouse_location: Location,
        pressed: Option<ButtonKind>,
        pixmap: &mut PixmapMut,
        resizable: bool,
        state: &WindowState,
    ) {
        let left_buttons_right_limit = self
            .right_buttons_start_x()
            .map_or(end_x, |rx| rx.min(end_x) - self.metrics.spacing);
        let buttons_left = self.buttons_left.iter().map(|x| (x, Side::Left));
        let buttons_right = self.buttons_right.iter().map(|x| (x, Side::Right));

        for (button, side) in buttons_left.chain(buttons_right) {
            let end = button.end_x(self.metrics);
            let is_visible = button.x() >= start_x
                && end <= end_x
                // If we have buttons from both sides and they overlap, prefer the right side
                && (side == Side::Right || end <= left_buttons_right_limit);

            if is_visible {
                button.draw(
                    scale,
                    self.metrics,
                    colors,
                    mouse_location,
                    pressed,
                    pixmap,
                    resizable,
                    state,
                );
            }
        }
    }

    fn parse_button_layout(sides: Option<(String, String)>) -> Option<ButtonLayout> {
        let Some((left_side, right_side)) = sides else {
            return None;
        };

        let buttons_left = Buttons::parse_button_layout_side(left_side, Side::Left);
        let buttons_right = Buttons::parse_button_layout_side(right_side, Side::Right);

        if buttons_left.is_empty() && buttons_right.is_empty() {
            warn!("No valid buttons found in configuration");
            return None;
        }

        Some((buttons_left, buttons_right))
    }

    fn parse_button_layout_side(config: String, side: Side) -> Vec<Button> {
        let mut buttons: Vec<Button> = vec![];

        for button in config.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let button_kind = match button {
                "close" => ButtonKind::Close,
                "maximize" => ButtonKind::Maximize,
                "minimize" => ButtonKind::Minimize,
                "appmenu" => {
                    debug!("Ignoring \"appmenu\" button");
                    continue;
                }
                _ => {
                    warn!("Ignoring unknown button type: {button}");
                    continue;
                }
            };

            buttons.push(Button::new(button_kind));
            if buttons.len() == 3 {
                break;
            }
        }

        // For the right side, we need to revert the order
        if side == Side::Right {
            buttons.into_iter().rev().collect()
        } else {
            buttons
        }
    }

    fn get_default_buttons_layout() -> ButtonLayout {
        (
            vec![],
            vec![
                Button::new(ButtonKind::Close),
                Button::new(ButtonKind::Maximize),
                Button::new(ButtonKind::Minimize),
            ],
        )
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Button {
    /// The button offset into the header bar canvas.
    offset: f32,
    /// The kind of the button.
    kind: ButtonKind,
}

impl Button {
    pub fn new(kind: ButtonKind) -> Self {
        Self { offset: 0., kind }
    }

    pub fn x(&self) -> f32 {
        self.offset
    }

    pub fn center_x(&self, metrics: ButtonMetrics) -> f32 {
        self.offset + metrics.size / 2.0
    }

    pub fn center_y() -> f32 {
        HEADER_SIZE as f32 / 2.0
    }

    pub fn end_x(&self, metrics: ButtonMetrics) -> f32 {
        self.offset + metrics.size
    }

    fn contains(&self, x: f32, y: f32, metrics: ButtonMetrics) -> bool {
        let half_w = metrics.hit_width() / 2.0;
        let half_h = metrics.hit_height() / 2.0;
        let cx = self.center_x(metrics);
        let cy = Self::center_y();
        x >= cx - half_w && x < cx + half_w && y >= cy - half_h && y < cy + half_h
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        scale: f32,
        metrics: ButtonMetrics,
        colors: &ColorMap,
        mouse_location: Location,
        pressed: Option<ButtonKind>,
        pixmap: &mut PixmapMut,
        resizable: bool,
        state: &WindowState,
    ) -> SkiaResult {
        let can_interact = resizable || self.kind != ButtonKind::Maximize;
        let hovered = mouse_location == Location::Button(self.kind) && can_interact;
        let active = hovered && pressed == Some(self.kind);
        let style = colors.button_style(self.kind);

        // Convert to pixels.
        let x = self.center_x(metrics) * scale;
        let y = Self::center_y() * scale;

        let sprite = active
            .then(|| style.active_sprite.pick(scale))
            .flatten()
            .or_else(|| hovered.then(|| style.hover_sprite.pick(scale)).flatten())
            .or_else(|| style.idle_sprite.pick(scale));
        if let Some((img, sprite_scale)) = sprite {
            let draw_w = img.width() as f32 * sprite_scale;
            let draw_h = img.height() as f32 * sprite_scale;
            let dx = (x - draw_w / 2.0).round();
            let dy = (y - draw_h / 2.0).round();
            if (sprite_scale - 1.0).abs() <= f32::EPSILON {
                pixmap.draw_pixmap(
                    dx as i32,
                    dy as i32,
                    img.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            } else {
                let paint = PixmapPaint {
                    quality: FilterQuality::Bilinear,
                    ..Default::default()
                };
                pixmap.draw_pixmap(
                    0,
                    0,
                    img.as_ref(),
                    &paint,
                    Transform::from_scale(sprite_scale, sprite_scale).post_translate(dx, dy),
                    None,
                );
            }
            return Some(());
        }

        let bg_color = if active {
            style
                .active_bg
                .or(style.hover_bg)
                .or(style.idle_bg)
                .unwrap_or(colors.button_hover)
        } else if hovered {
            style
                .hover_bg
                .or(style.idle_bg)
                .unwrap_or(colors.button_hover)
        } else {
            style.idle_bg.unwrap_or(colors.button_idle)
        };

        if bg_color.alpha() > 0.0 {
            let radius = (metrics.size / 2.0) * scale;
            let circle = PathBuilder::from_circle(x, y, radius)?;
            let button_bg = Paint {
                shader: Shader::SolidColor(bg_color),
                anti_alias: true,
                ..Default::default()
            };
            pixmap.fill_path(
                &circle,
                &button_bg,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }

        let mut icon_color = if active {
            style
                .active_icon
                .or(style.hover_icon)
                .or(style.icon)
                .unwrap_or(colors.button_icon)
        } else if hovered {
            style
                .hover_icon
                .or(style.icon)
                .unwrap_or(colors.button_icon)
        } else {
            style.icon.unwrap_or(colors.button_icon)
        };
        if bg_color.alpha() <= 0.0 && icon_color.alpha() <= 0.0 {
            icon_color = colors.button_icon;
        }
        if icon_color.alpha() <= 0.0 {
            return Some(());
        }
        let button_icon_paint = Paint {
            shader: Shader::SolidColor(icon_color),
            anti_alias: self.kind == ButtonKind::Close,
            ..Default::default()
        };
        let icon_scale = (metrics.size / 24.0).clamp(0.65, 1.0) * scale;

        // Draw the icon.
        match self.kind {
            ButtonKind::Close => {
                let x_icon = {
                    let size = 3.5 * icon_scale;
                    let mut pb = PathBuilder::new();

                    {
                        let sx = x - size;
                        let sy = y - size;
                        let ex = x + size;
                        let ey = y + size;

                        pb.move_to(sx, sy);
                        pb.line_to(ex, ey);
                        pb.close();
                    }

                    {
                        let sx = x - size;
                        let sy = y + size;
                        let ex = x + size;
                        let ey = y - size;

                        pb.move_to(sx, sy);
                        pb.line_to(ex, ey);
                        pb.close();
                    }

                    pb.finish()?
                };

                pixmap.stroke_path(
                    &x_icon,
                    &button_icon_paint,
                    &Stroke {
                        width: 1.1 * scale,
                        ..Default::default()
                    },
                    Transform::identity(),
                    None,
                );
            }
            ButtonKind::Maximize => {
                let path2 = {
                    let size = 8.0 * icon_scale;
                    let hsize = size / 2.0;
                    let mut pb = PathBuilder::new();

                    let x = x - hsize;
                    let y = y - hsize;
                    if state.contains(WindowState::MAXIMIZED) {
                        let offset = 2.0 * icon_scale;
                        if let Some(rect) =
                            Rect::from_xywh(x, y + offset, size - offset, size - offset)
                        {
                            pb.push_rect(rect);
                            pb.move_to(rect.left() + offset, rect.top() - offset);
                            pb.line_to(rect.right() + offset, rect.top() - offset);
                            pb.line_to(rect.right() + offset, rect.bottom() - offset + 0.5);
                        }
                    } else if let Some(rect) = Rect::from_xywh(x, y, size, size) {
                        pb.push_rect(rect);
                    }

                    pb.finish()?
                };

                pixmap.stroke_path(
                    &path2,
                    &button_icon_paint,
                    &Stroke {
                        width: 1.0 * scale,
                        ..Default::default()
                    },
                    Transform::identity(),
                    None,
                );
            }
            ButtonKind::Minimize => {
                let len = 8.0 * icon_scale;
                let hlen = len / 2.0;
                pixmap.fill_rect(
                    Rect::from_xywh(x - hlen, y + hlen, len, scale)?,
                    &button_icon_paint,
                    Transform::identity(),
                    None,
                );
            }
        }

        Some(())
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ButtonKind {
    Close,
    Maximize,
    Minimize,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}
