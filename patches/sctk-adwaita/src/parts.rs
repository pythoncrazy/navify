use smithay_client_toolkit::reexports::client::{
    protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface},
    Dispatch, QueueHandle,
};

use smithay_client_toolkit::{compositor::SurfaceData, subcompositor::SubsurfaceData};

use smithay_client_toolkit::subcompositor::SubcompositorState;

use crate::surface::{Part, Rect};
use crate::theme::{header_size, BORDER_SIZE, RESIZE_HANDLE_SIZE};

/// The decoration's 'parts'.
#[derive(Debug)]
pub struct DecorationParts {
    parts: [Part; 5],
}

impl DecorationParts {
    // XXX keep in sync with `Self;:new`.
    // Order is important. The lower the number, the earlier the part gets drawn.
    // Because the header can overlap other parts, we draw it last.
    pub const TOP: usize = 0;
    pub const LEFT: usize = 1;
    pub const RIGHT: usize = 2;
    pub const BOTTOM: usize = 3;
    pub const HEADER: usize = 4;

    pub fn new<State>(
        base_surface: &WlSurface,
        subcompositor: &SubcompositorState,
        queue_handle: &QueueHandle<State>,
    ) -> Self
    where
        State: Dispatch<WlSurface, SurfaceData> + Dispatch<WlSubsurface, SubsurfaceData> + 'static,
    {
        // XXX the order must be in sync with associated constants.
        let b = BORDER_SIZE;
        let grip = RESIZE_HANDLE_SIZE;
        let inset = (b - grip) as i32;
        let left = -(b as i32);
        let top = -(header_size() as i32);
        let rect = |x, y, width, height| Rect { x, y, width, height };
        let part = |surface_rect, input_rect| {
            let (subsurface, surface) = subcompositor.create_subsurface(base_surface.clone(), queue_handle);
            // Sync with the parent surface.
            subsurface.set_sync();
            Part { surface, subsurface, surface_rect, input_rect }
        };
        let parts = [
            part(rect(left, top + left, 0, b), Some(rect(inset, inset, 0, grip))),
            part(rect(left, top, b, 0), Some(rect(inset, 0, grip, 0))),
            part(rect(0, top, b, 0), Some(rect(0, 0, grip, 0))),
            part(rect(left, 0, 0, b), Some(rect(inset, 0, 0, grip))),
            part(rect(0, top, 0, header_size()), None),
        ];
        Self { parts }
    }

    pub fn parts(&self) -> std::iter::Enumerate<std::slice::Iter<'_, Part>> {
        self.parts.iter().enumerate()
    }

    pub fn hide(&self, all: bool) {
        for part in &self.parts[..if all { self.parts.len() } else { Self::HEADER }] {
            if all {
                part.subsurface.set_sync();
            }
            part.surface.attach(None, 0, 0);
            part.surface.commit();
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        for i in [Self::TOP, Self::BOTTOM] {
            let part = &mut self.parts[i];
            part.surface_rect.width = width + 2 * BORDER_SIZE;
            part.input_rect.as_mut().expect("border input").width = width + 2 * RESIZE_HANDLE_SIZE;
        }
        for i in [Self::LEFT, Self::RIGHT] {
            let part = &mut self.parts[i];
            part.surface_rect.height = height + header_size();
            part.input_rect.as_mut().expect("border input").height = height + header_size();
        }
        self.parts[Self::BOTTOM].surface_rect.y = height as i32;
        self.parts[Self::RIGHT].surface_rect.x = width as i32;
        self.parts[Self::HEADER].surface_rect.width = width;
    }

    pub fn header(&self) -> &Part {
        &self.parts[Self::HEADER]
    }

    pub fn side_height(&self) -> u32 {
        self.parts[Self::LEFT].surface_rect.height
    }
}
