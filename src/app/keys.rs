use super::*;

pub(super) fn keys(
    key: &Key,
    latin: Option<char>,
    m: Modifiers,
    repeat: bool,
    status: iced::event::Status,
) -> Option<Message> {
    use iced::keyboard::key::Named::*;
    let k = match key {
        Key::Named(
            Shift | Control | Alt | AltGraph | Super | Meta | Hyper | Symbol | SymbolLock | Fn
            | FnLock | CapsLock | NumLock | ScrollLock,
        )
        | Key::Unidentified => return None,
        Key::Named(n) => format!("{n:?}"),
        Key::Character(c) => latin.map_or_else(|| c.to_uppercase(), |c| c.to_uppercase().collect()),
    };
    let mods = [
        (m.command(), "C+"),
        (m.alt(), "Alt+"),
        (m.shift(), "Shift+"),
    ];
    let c = mods.iter().filter(|x| x.0).map(|x| x.1).collect::<String>() + &k;
    let alt = m.alt() && matches!(key, Key::Named(_)) && !cfg!(target_os = "macos");
    match (c.as_str(), status) {
        ("Escape", _) => Some(Message::MenuClose),
        (_, iced::event::Status::Captured) if !alt => None,
        _ => Some(Message::Key(c, repeat)),
    }
}

pub fn key_label(c: &str) -> String {
    let cmd = ["Ctrl+", "Cmd+"][usize::from(cfg!(target_os = "macos"))];
    let c = c.replace("C+", cmd).replace("ArrowLeft", "\u{2190}");
    let c = c.replace("ArrowUp", "\u{2191}");
    let c = c.replace("ArrowRight", "\u{2192}");
    c.replace("ArrowDown", "\u{2193}")
}

pub type KeyAction = (&'static str, &'static str, &'static str, fn() -> Message);
pub const KEY_GROUPS: [(&str, usize); 4] = [
    ("Basic", 11),
    ("Playback", 10),
    ("Navigation", 4),
    ("Layout", 3),
];

pub const KEYS: [KeyAction; 28] = [
    ("new_playlist", "Create new playlist", "C+N", || {
        Message::PlNew(String::new(), Vec::new())
    }),
    ("quick", "Quick search", "C+K", || {
        task(|a| {
            (a.menu, a.modal) = (None, Some((Arc::from(""), 8)));
            (a.quick, a.quick_at) = (Some(String::new()), 0);
            op::focus("layer")
        })
    }),
    ("search", "Search", "C+L", || {
        task(|a| {
            let go = !a.route.starts_with("search");
            let go = go.then(|| a.update(Message::Nav("search".into())));
            Task::batch(go.into_iter().chain([op::focus("search")]))
        })
    }),
    ("select_all", "Select all", "C+A", || Message::SelectAll),
    ("filter", "Filter", "C+F", || {
        task(|a| {
            let id = match a.route.as_str() {
                "settings" => "setfind",
                r if r.starts_with("playlist:") => "plfind",
                _ => return Task::none(),
            };
            a.pl_find.get_or_insert_default();
            Task::batch([a.scroll_to(0.0), op::focus(id)])
        })
    }),
    ("lib_find", "Search in Your Library", "C+Alt+F", || {
        task(|a| {
            a.cfg.settings.lib_collapsed = false;
            a.lib_find.get_or_insert_default();
            op::focus("libfind")
        })
    }),
    ("settings", "Settings", "C+,", || {
        Message::Nav("settings".into())
    }),
    ("shortcuts", "Keyboard shortcuts", "C+/", || {
        act(|a| match a.modal {
            Some((_, 3)) => a.modal = None,
            _ => a.modal = Some((Arc::from(""), 3)),
        })
    }),
    ("close", "Close the window", "C+W", || Message::CloseWindow),
    ("quit", "Quit", "C+Q", || Message::Close),
    ("log_out", "Log out", "Alt+Shift+F6", || Message::LogOut),
    ("toggle", "Play or pause", "Space", || Message::Toggle),
    ("like", "Like the current song", "Alt+Shift+B", || {
        task(|a| {
            let s = a.current_song().filter(|s| s.url.is_empty());
            let s = s.map(|s| (s.id.clone(), !a.is_starred(&s.id, s.starred)));
            Task::batch(s.map(|(id, on)| a.update(Message::Star(2, vec![id], on))))
        })
    }),
    ("shuffle", "Shuffle", "C+S", || Message::Shuffle),
    ("repeat", "Repeat", "C+R", || act(App::repeat)),
    ("prev", "Previous track", "C+ArrowLeft", || Message::Prev),
    ("next", "Next track", "C+ArrowRight", || Message::Next(true)),
    ("seek_back", "Seek backward", "Shift+ArrowLeft", || {
        Message::Step(false, -1.0)
    }),
    ("seek_fwd", "Seek forward", "Shift+ArrowRight", || {
        Message::Step(false, 1.0)
    }),
    ("vol_up", "Volume up", "C+ArrowUp", || {
        Message::Step(true, 1.0)
    }),
    ("vol_down", "Volume down", "C+ArrowDown", || {
        Message::Step(true, -1.0)
    }),
    ("home", "Home", "Alt+Shift+H", || {
        Message::Nav("home".into())
    }),
    ("back", "Go back", "Alt+ArrowLeft", || Message::Back),
    ("forward", "Go forward", "Alt+ArrowRight", || Message::Fwd),
    ("liked", "Liked Songs", "Alt+Shift+S", || {
        Message::Nav("liked".into())
    }),
    ("library", "Collapse Your Library", "Alt+Shift+L", || {
        act(App::lib_collapse)
    }),
    ("now_playing", "Now playing view", "Alt+Shift+J", || {
        Message::Panel(1)
    }),
    ("queue", "Queue", "Alt+Shift+Q", || Message::Panel(2)),
];

pub(super) fn layer_focus(
    layer: bool,
    pick: impl Fn(Option<usize>, usize) -> usize + Send + 'static,
) -> Task<Message> {
    use iced::advanced::widget::operation::{Focusable, Outcome};
    use iced::advanced::widget::{Id, Operation};
    type Pick = Box<dyn Fn(Option<usize>, usize) -> usize + Send>;
    struct Focus(bool, Option<Pick>, usize, Option<usize>);
    impl Operation<Message> for Focus {
        fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation<Message>)) {
            f(self);
        }
        fn focusable(&mut self, id: Option<&Id>, _: iced::Rectangle, s: &mut dyn Focusable) {
            let (mine, n) = (!self.0 || id == Some(&Id::from("layer")), self.2);
            self.2 += mine as usize;
            match &self.1 {
                Some(_) if mine && s.is_focused() => self.3 = Some(n),
                Some(_) => {}
                None if mine && self.3 == Some(n) => s.focus(),
                None => s.unfocus(),
            }
        }
        fn finish(&self) -> Outcome<Message> {
            match &self.1 {
                Some(p) if self.2 > 0 => {
                    Outcome::Chain(Box::new(Focus(self.0, None, 0, Some(p(self.3, self.2)))))
                }
                _ => Outcome::None,
            }
        }
    }
    iced::advanced::widget::operate(Focus(layer, Some(Box::new(pick)), 0, None))
}

pub static DOWN: AtomicBool = AtomicBool::new(false);
pub static STILL: AtomicBool = AtomicBool::new(false);
pub static CURSOR: AtomicU64 = AtomicU64::new(0);
pub fn cursor() -> (f32, f32) {
    point(CURSOR.load(Relaxed))
}

pub fn bits(x: f32, y: f32) -> u64 {
    (x.to_bits() as u64) << 32 | y.to_bits() as u64
}

pub fn point(bits: u64) -> (f32, f32) {
    (
        f32::from_bits((bits >> 32) as u32),
        f32::from_bits(bits as u32),
    )
}

pub static SHIFT: AtomicU64 = AtomicU64::new(0);
pub static MODS: AtomicU32 = AtomicU32::new(0);
pub static ANCHOR: Mutex<iced::Rectangle> =
    Mutex::new(iced::Rectangle::new(iced::Point::ORIGIN, iced::Size::ZERO));
