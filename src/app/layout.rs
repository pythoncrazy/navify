use super::*;

impl App {
    pub fn scroll(&self) -> (f32, f32) {
        let h = self.view_size().1 - 152.0;
        self.scrolls.get(&self.route).copied().unwrap_or((0.0, h))
    }

    pub fn scale(&self) -> f32 {
        self.cfg.settings.zoom
    }

    pub fn view_size(&self) -> (f32, f32) {
        let (w, h) = self.full_size.unwrap_or(self.cfg.settings.window);
        let s = self.scale();
        (w / s, h / s)
    }

    pub(crate) fn pick(&mut self, key: String, n: usize) {
        let m = Modifiers::from_bits_truncate(MODS.load(Relaxed));
        let same = self.sel.as_ref().is_some_and(|s| s.0 == key);
        if same && m.shift() {
            self.picked = (self.anchor.min(n)..=self.anchor.max(n)).collect();
        } else if same && m.command() {
            if !self.picked.remove(&n) {
                self.picked.insert(n);
            }
            self.anchor = n;
        } else {
            (self.picked, self.anchor) = ([n].into(), n);
        }
        self.sel = Some((key, n));
    }

    pub fn row_h(&self) -> f32 {
        let k = self.route.split(':').next().unwrap_or("");
        let c = self.cfg.settings.compact && matches!(k, "album" | "playlist" | "liked" | "songs");
        [56.0, 32.0][usize::from(c)]
    }

    pub fn lib_layout(&self) -> (u8, usize, f32, f32) {
        let view = [self.cfg.settings.lib_view, 1][usize::from(self.lib_mini())];
        let inner = self.lib_w() - 16.0;
        let grid = |v, min: f32, text: f32| {
            let n = ((inner / min) as usize).max(2);
            (v, n, inner / n as f32, inner / n as f32 + text)
        };
        match view {
            0 => (0, 1, inner, 32.0),
            2 => grid(2, 90.0, 0.0),
            3 => grid(3, 128.0, 50.0),
            _ => (1, 1, inner, 64.0),
        }
    }

    pub fn lib_mini(&self) -> bool {
        let s = &self.cfg.settings;
        let right = [40.0, s.panels.1 + 8.0][usize::from(self.panel > 0)];
        s.lib_collapsed || self.view_size().0 - 24.0 - s.panels.0 - right < 400.0
    }

    pub fn lib_w(&self) -> f32 {
        [self.cfg.settings.panels.0, 72.0][usize::from(self.lib_mini())]
    }

    pub fn menu_is(&self, kind: &MenuKind) -> bool {
        let open = self.menu.as_ref().map(|m| std::mem::discriminant(&m.kind));
        open == Some(std::mem::discriminant(kind))
    }

    pub fn menu_on(&self, route: &str) -> bool {
        self.menu.as_ref().is_some_and(|m| match &m.kind {
            MenuKind::Album(a) => route == format!("album:{}", a.id),
            MenuKind::Artist(a) => route == format!("artist:{}", a.id),
            MenuKind::Playlist(p) => route == format!("playlist:{}", p.id),
            _ => false,
        })
    }

    pub fn right_w(&self) -> f32 {
        self.cfg.settings.panels.1
    }

    pub fn main_w(&self) -> f32 {
        self.pane_w().min(crate::pages::PAGE)
    }

    pub fn pane_w(&self) -> f32 {
        let right = [40.0, self.right_w() + 8.0][usize::from(self.panel > 0)];
        self.view_size().0 - 24.0 - self.lib_w() - right
    }

    pub fn grid(&self) -> (usize, f32) {
        let pad = match self.route.split(':').next() {
            Some("home") => 56.0,
            Some("search") => 48.0,
            _ => 24.0,
        };
        let w = self.main_w() - pad;
        let n = ((w / 180.0) as usize).max(2);
        (n, w / n as f32)
    }

    pub(crate) fn scroll_to(&self, y: f32) -> Task<Message> {
        self.at.set(y);
        STILL.store(true, Relaxed);
        op::scroll_to(crate::view::SCROLL, AbsoluteOffset { x: 0.0, y })
    }

    pub(super) fn focus_move(&self, back: bool) -> Task<Message> {
        let layer = self.modal.is_some() || self.menu.is_some();
        layer_focus(layer, move |cur, n| match cur {
            Some(i) => (i + if back { n - 1 } else { 1 }) % n,
            None if back => n - 1,
            None => 0,
        })
    }
}
