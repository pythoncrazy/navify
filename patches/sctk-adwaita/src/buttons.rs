use smithay_client_toolkit::reexports::csd_frame::{WindowManagerCapabilities, WindowState};
use tiny_skia::{FillRule, PathBuilder, PixmapMut, Rect, Stroke, Transform};

use crate::theme::{metrics, ColorMap};
use crate::{Location, SkiaResult};

#[derive(Debug)]
pub(crate) struct Buttons {
    layout: [Vec<ButtonKind>; 2],
    buttons_left: Vec<Button>,
    buttons_right: Vec<Button>,
}

impl Buttons {
    pub fn new(layout: Option<(String, String)>) -> Self {
        let parse = |s: &str| {
            s.split(',')
                .take(3)
                .filter_map(|name| match name {
                    "close" => Some(ButtonKind::Close),
                    "maximize" => Some(ButtonKind::Maximize),
                    "minimize" => Some(ButtonKind::Minimize),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let (left, right) = layout.unwrap_or_default();
        let left = parse(&left);
        let mut right = parse(&right);
        if left.is_empty() && right.is_empty() {
            right = vec![ButtonKind::Minimize, ButtonKind::Maximize, ButtonKind::Close];
        }
        right.reverse();
        let mut buttons = Self { layout: [left, right], buttons_left: Vec::new(), buttons_right: Vec::new() };
        buttons.update_wm_capabilities(WindowManagerCapabilities::all());
        buttons
    }

    /// Rearrange the buttons with the new width.
    pub fn arrange(&mut self, width: u32, margin_h: f32) {
        let metrics = metrics();
        let mut left_x = metrics.inset.0 + margin_h;
        let mut right_x = width as f32 - metrics.inset.1;

        for button in &mut self.buttons_left {
            button.offset = left_x;

            // Add the button size plus spacing
            left_x += metrics.button.0 + metrics.spacing;
        }

        for button in &mut self.buttons_right {
            // Subtract the button size.
            right_x -= metrics.button.0;

            // Update it
            button.offset = right_x;

            // Subtract spacing for the next button.
            right_x -= metrics.spacing;
        }
    }

    /// Find the coordinate of the button.
    pub fn find_button(&self, x: f64, y: f64) -> Location {
        let x = x as f32;
        let y = y as f32;
        let buttons = self.buttons_left.iter().chain(self.buttons_right.iter());

        for button in buttons {
            if button.contains(x, y) {
                return Location::Button(button.kind);
            }
        }

        Location::Head
    }

    pub fn update_wm_capabilities(&mut self, caps: WindowManagerCapabilities) {
        let supported = |kind: &ButtonKind| match kind {
            ButtonKind::Close => true,
            ButtonKind::Maximize => caps.contains(WindowManagerCapabilities::MAXIMIZE),
            ButtonKind::Minimize => caps.contains(WindowManagerCapabilities::MINIMIZE),
        };
        [self.buttons_left, self.buttons_right] =
            self.layout.each_ref().map(|side| side.iter().copied().filter(supported).map(Button::new).collect());
    }

    pub fn right_buttons_start_x(&self) -> Option<f32> {
        self.buttons_right.last().map(|button| button.x())
    }

    pub fn left_buttons_end_x(&self) -> Option<f32> {
        self.buttons_left.last().map(|button| button.end_x())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        start_x: f32,
        end_x: f32,
        scale: f32,
        colors: &ColorMap,
        mouse_location: Location,
        pixmap: &mut PixmapMut,
        resizable: bool,
        state: &WindowState,
    ) {
        for button in self.visible(start_x, end_x) {
            button.draw(scale, colors, mouse_location, pixmap, resizable, state);
        }
    }

    /// The buttons that fit between `start_x` and `end_x`.
    pub fn visible(&self, start_x: f32, end_x: f32) -> impl Iterator<Item = &Button> {
        let limit = self.right_buttons_start_x().unwrap_or(end_x).min(end_x) - metrics().spacing;
        let left = self.buttons_left.iter().filter(move |b| b.end_x() < limit);
        left.chain(&self.buttons_right).filter(move |b| b.x() >= start_x && b.end_x() <= end_x)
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

    pub fn kind(&self) -> ButtonKind {
        self.kind
    }

    pub fn radius(&self) -> f32 {
        metrics().button.0 / 2.0
    }

    pub fn x(&self) -> f32 {
        self.offset
    }

    pub fn center_x(&self) -> f32 {
        self.offset + self.radius()
    }

    pub fn center_y(&self) -> f32 {
        metrics().button_top + metrics().button.1 / 2.0
    }

    pub fn end_x(&self) -> f32 {
        self.offset + metrics().button.0
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        let metrics = metrics();
        x > self.offset
            && x < self.offset + metrics.button.0
            && y > metrics.button_top
            && y < metrics.button_top + metrics.button.1
    }

    pub fn draw(
        &self,
        scale: f32,
        colors: &ColorMap,
        mouse_location: Location,
        pixmap: &mut PixmapMut,
        resizable: bool,
        state: &WindowState,
    ) -> SkiaResult {
        let button_bg =
            if mouse_location == Location::Button(self.kind) && (resizable || self.kind != ButtonKind::Maximize) {
                colors.button_hover_paint()
            } else {
                colors.button_idle_paint()
            };

        // Convert to pixels.
        let x = self.center_x() * scale;
        let y = self.center_y() * scale;
        let radius = self.radius() * scale;

        // Draw the button background.
        let circle = PathBuilder::from_circle(x, y, radius)?;
        pixmap.fill_path(&circle, &button_bg, FillRule::Winding, Transform::identity(), None);

        let mut button_icon_paint = colors.button_icon_paint();
        // Do AA only for diagonal lines.
        button_icon_paint.anti_alias = self.kind == ButtonKind::Close;

        // Draw the icon.
        let mut path = PathBuilder::new();
        let d = 4.0 * scale;
        let width = match self.kind {
            ButtonKind::Minimize => {
                pixmap.fill_rect(Rect::from_xywh(x - d, y + d, 2.0 * d, scale)?, &button_icon_paint, Transform::identity(), None);
                return Some(());
            }
            ButtonKind::Close => {
                let r = 3.5 * scale;
                for dy in [-r, r] {
                    path.move_to(x - r, y + dy);
                    path.line_to(x + r, y - dy);
                    path.close();
                }
                1.1 * scale
            }
            ButtonKind::Maximize => {
                let offset = if state.contains(WindowState::MAXIMIZED) { 2.0 * scale } else { 0.0 };
                let size = 2.0 * d - offset;
                let rect = Rect::from_xywh(x - d, y - d + offset, size, size)?;
                path.push_rect(rect);
                if offset > 0.0 {
                    path.move_to(rect.left() + offset, y - d);
                    path.line_to(x + d, y - d);
                    path.line_to(x + d, rect.bottom() - offset + 0.5);
                }
                scale
            }
        };
        pixmap.stroke_path(&path.finish()?, &button_icon_paint, &Stroke { width, ..Default::default() }, Transform::identity(), None);
        Some(())
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ButtonKind {
    Close,
    Maximize,
    Minimize,
}
