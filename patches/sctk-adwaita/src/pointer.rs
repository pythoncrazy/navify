use std::time::Duration;

use smithay_client_toolkit::reexports::csd_frame::{
    CursorIcon, FrameAction, ResizeEdge, WindowManagerCapabilities, WindowState,
};

use crate::{buttons::ButtonKind, theme::header_size};

const DOUBLE_CLICK_DURATION: Duration = Duration::from_millis(400);

#[derive(Debug, Default)]
pub(crate) struct MouseState {
    pub location: Location,
    position: (f64, f64),
    last_normal_click: Option<Duration>,
    pub pressed: Option<ButtonKind>,
    pub titlebar: TitlebarActions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TitlebarActions {
    pub double_click: TitlebarAction,
    pub right_click: TitlebarAction,
}

impl Default for TitlebarActions {
    fn default() -> Self {
        Self { double_click: TitlebarAction::ToggleMaximize, right_click: TitlebarAction::Menu }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TitlebarAction {
    None,
    ToggleMaximize,
    Minimize,
    Menu,
}

impl TitlebarAction {
    /// A GTK setting's value, or `default` for one Chromium does not know. Wayland cannot
    /// lower a window, so `lower` does nothing.
    pub fn parse(value: &str, default: Self) -> Self {
        match value {
            "none" | "lower" => Self::None,
            "toggle-maximize" => Self::ToggleMaximize,
            "minimize" => Self::Minimize,
            "menu" => Self::Menu,
            _ => default,
        }
    }

    fn act(
        self,
        position: (f64, f64),
        state: &WindowState,
        wm_capabilities: &WindowManagerCapabilities,
    ) -> Option<FrameAction> {
        let can = |capability| wm_capabilities.contains(capability);
        match self {
            Self::ToggleMaximize if can(WindowManagerCapabilities::MAXIMIZE) => {
                Some(if state.contains(WindowState::MAXIMIZED) {
                    FrameAction::UnMaximize
                } else {
                    FrameAction::Maximize
                })
            }
            Self::Minimize if can(WindowManagerCapabilities::MINIMIZE) => Some(FrameAction::Minimize),
            Self::Menu if can(WindowManagerCapabilities::WINDOW_MENU) => {
                // The menu is relative to the base surface: the GTK header starts at x=0, the
                // fallback one at -1 except when maximized.
                let offset = if crate::gtk::settings().is_none() && !state.contains(WindowState::MAXIMIZED) {
                    crate::theme::VISIBLE_BORDER_SIZE as i32
                } else {
                    0
                };
                Some(FrameAction::ShowMenu(position.0 as i32 - offset, position.1 as i32 - header_size() as i32))
            }
            _ => None,
        }
    }
}

impl MouseState {
    pub fn new(titlebar: TitlebarActions) -> Self {
        Self { titlebar, ..Self::default() }
    }

    pub fn click(
        &mut self,
        timestamp: Duration,
        pressed: bool,
        resizable: bool,
        state: &WindowState,
        wm_capabilities: &WindowManagerCapabilities,
    ) -> Option<FrameAction> {
        let prior = self.pressed.take();
        // Like GTK, a button acts when released over the button it was pressed on.
        if !pressed {
            let Location::Button(kind) = self.location else { return None };
            if prior != Some(kind) {
                return None;
            }
            return match kind {
                ButtonKind::Close => Some(FrameAction::Close),
                ButtonKind::Minimize => TitlebarAction::Minimize.act(self.position, state, wm_capabilities),
                ButtonKind::Maximize if resizable => {
                    TitlebarAction::ToggleMaximize.act(self.position, state, wm_capabilities)
                }
                _ => None,
            };
        }
        let last = self.last_normal_click.take();
        match self.location {
            Location::Edge(edge) if resizable => Some(FrameAction::Resize(edge)),
            Location::Button(kind) => {
                self.pressed = Some(kind);
                None
            }
            Location::Head
                if last.and_then(|t| timestamp.checked_sub(t)).is_some_and(|d| d < DOUBLE_CLICK_DURATION) =>
            {
                let action = self.titlebar.double_click;
                if !resizable && action == TitlebarAction::ToggleMaximize {
                    return None;
                }
                action.act(self.position, state, wm_capabilities)
            }
            Location::Head => {
                self.last_normal_click = Some(timestamp);
                Some(FrameAction::Move)
            }
            _ => None,
        }
    }

    pub fn alternate_click(
        &mut self,
        pressed: bool,
        state: &WindowState,
        wm_capabilities: &WindowManagerCapabilities,
    ) -> Option<FrameAction> {
        self.last_normal_click = None;

        match self.location {
            Location::Head | Location::Button(_) if pressed => {
                self.titlebar.right_click.act(self.position, state, wm_capabilities)
            }
            _ => None,
        }
    }

    pub fn moved(&mut self, location: Location, x: f64, y: f64, resizable: bool) -> CursorIcon {
        self.location = location;
        self.position = (x, y);
        let Location::Edge(edge) = location else { return CursorIcon::Default };
        match edge {
            _ if !resizable => CursorIcon::Default,
            ResizeEdge::Top => CursorIcon::NResize,
            ResizeEdge::TopRight => CursorIcon::NeResize,
            ResizeEdge::Right => CursorIcon::EResize,
            ResizeEdge::BottomRight => CursorIcon::SeResize,
            ResizeEdge::Bottom => CursorIcon::SResize,
            ResizeEdge::BottomLeft => CursorIcon::SwResize,
            ResizeEdge::Left => CursorIcon::WResize,
            ResizeEdge::TopLeft => CursorIcon::NwResize,
            _ => CursorIcon::Default,
        }
    }

    pub fn left(&mut self) {
        self.location = Location::None;
        self.pressed = None;
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum Location {
    #[default]
    None,
    Head,
    Edge(ResizeEdge),
    Button(ButtonKind),
}
