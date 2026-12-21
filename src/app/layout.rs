use super::*;

pub(super) const BARS: f32 = 152.0;

pub(super) fn scroll_list(list: &'static str, y: f32) -> Task<Message> {
    op::scroll_to(list, AbsoluteOffset { x: 0.0, y })
}

impl App {
    pub fn scroll(&self) -> (f32, f32) {
        let scroll = self.scrolls.get(&self.route).copied();
        scroll.unwrap_or((0.0, self.view_size().1 - BARS))
    }

    pub fn list_window(&self, top: f32) -> (f32, f32) {
        let (offset, view) = self.scroll();
        let step = crate::pages::SCROLL_STEP;
        let start = (offset / step).floor() * step;
        (start - top, view + step)
    }

    pub fn scale(&self) -> f32 {
        self.cfg.settings.zoom
    }

    pub fn view_size(&self) -> (f32, f32) {
        let (w, h) = self.window.size.unwrap_or(self.cfg.settings.window);
        let s = self.scale();
        (w / s, h / s)
    }

    pub fn row_h(&self) -> f32 {
        match self.route.split(':').next() {
            Some("album" | "playlist" | "liked" | "songs") if self.cfg.settings.compact => 32.0,
            _ => 56.0,
        }
    }

    pub fn lib_layout(&self) -> (u8, usize, f32, f32) {
        let width = self.library_width() - 16.0;
        let grid = |view, min_width: f32, text: f32| {
            let columns = ((width / min_width) as usize).max(2);
            let side = width / columns as f32;
            (view, columns, side, side + text)
        };
        match either(self.library_is_narrow(), 1, self.cfg.settings.lib_view) {
            0 => (0, 1, width, 32.0),
            2 => grid(2, 90.0, 0.0),
            3 => grid(3, 128.0, 50.0),
            _ => (1, 1, width, 64.0),
        }
    }

    pub fn library_is_narrow(&self) -> bool {
        let settings = &self.cfg.settings;
        settings.lib_collapsed
            || self.view_size().0 - 24.0 - settings.panels.0 - self.panel_space() < 400.0
    }

    pub fn library_width(&self) -> f32 {
        either(self.library_is_narrow(), 72.0, self.cfg.settings.panels.0)
    }

    pub fn lib_top(&self) -> Task<Message> {
        self.lib_scroll.set(0.0);
        scroll_list("library", 0.0)
    }

    pub fn lib_collapse(&mut self) {
        self.cfg.settings.lib_collapsed ^= true;
    }

    pub(super) fn drag_divider(&mut self, x: f32) {
        let (width, settings) = (self.view_size().0, &mut self.cfg.settings);
        match self.drag {
            Some(0) if x < 208.0 => settings.lib_collapsed = true,
            Some(0) => {
                settings.lib_collapsed = false;
                settings.panels.0 = (x - 12.0).clamp(280.0, 480.0);
            }
            Some(_) => settings.panels.1 = (width - 12.0 - x).clamp(280.0, 420.0),
            None => {}
        }
    }

    pub fn right_w(&self) -> f32 {
        self.cfg.settings.panels.1
    }

    pub fn side(&self) -> u8 {
        let page = self.view_size().0 - 24.0 - 72.0 - 8.0 - self.right_w();
        either(page < 360.0, 0, self.panel)
    }

    fn panel_space(&self) -> f32 {
        either(self.side() > 0, self.right_w() + 8.0, 40.0)
    }

    pub fn main_w(&self) -> f32 {
        self.pane_w().min(crate::pages::PAGE)
    }

    pub fn pane_w(&self) -> f32 {
        self.view_size().0 - 24.0 - self.library_width() - self.panel_space()
    }

    pub fn grid(&self) -> (usize, f32) {
        let pad = match self.route.split(':').next() {
            Some("home") => 56.0,
            Some("search") => 48.0,
            _ => 24.0,
        };
        let width = self.main_w() - pad;
        let columns = ((width / 180.0) as usize).max(2);
        (columns, width / columns as f32)
    }

    pub(crate) fn scroll_to(&self, y: f32) -> Task<Message> {
        self.at.set(y);
        STILL.store(true, Relaxed);
        let free = crate::pages::lyric_line(self) == crate::pages::LYRIC_OFF;
        either(free, scroll_list(crate::view::SCROLL, y), Task::none())
    }

    pub(super) fn keep_scrolls(&self) -> Task<Message> {
        let library = scroll_list("library", self.lib_scroll.get());
        Task::batch([self.scroll_to(self.at.get()), library, self.scroll_side()])
    }

    pub(super) fn scroll_side(&self) -> Task<Message> {
        scroll_list(crate::view::SIDE, self.side_at().get())
    }

    pub fn side_at(&self) -> &Cell<f32> {
        &self.queue_y[usize::from(self.recent_tab)]
    }
}
