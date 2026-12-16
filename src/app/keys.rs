use super::*;

pub(super) fn key_event(
    key: &Key,
    latin: Option<char>,
    mods: Modifiers,
    repeat: bool,
    status: iced::event::Status,
) -> Option<Message> {
    use iced::keyboard::key::Named::*;
    let name = match key {
        Key::Named(
            Shift | Control | Alt | AltGraph | Super | Meta | Hyper | Symbol | SymbolLock | Fn
            | FnLock | CapsLock | NumLock | ScrollLock,
        )
        | Key::Unidentified => return None,
        Key::Named(n) => format!("{n:?}"),
        Key::Character(c) => latin.map_or_else(|| c.to_uppercase(), |c| c.to_uppercase().collect()),
    };
    let held = [
        (mods.command(), "C+"),
        (mods.alt(), "Alt+"),
        (mods.shift(), "Shift+"),
    ];
    let held = held.iter().filter(|x| x.0).map(|x| x.1);
    let combo = held.chain([&*name]).collect::<String>();
    let alt = mods.alt() && matches!(key, Key::Named(_)) && !cfg!(target_os = "macos");
    match status {
        _ if combo == "Escape" => Some(Message::MenuClose),
        iced::event::Status::Captured if !alt => None,
        _ => Some(Message::Key(combo, repeat)),
    }
}

pub fn key_label(combo: &str) -> String {
    let command = if cfg!(target_os = "macos") {
        "Cmd+"
    } else {
        "Ctrl+"
    };
    combo
        .replace("C+", command)
        .replace("ArrowLeft", "\u{2190}")
        .replace("ArrowUp", "\u{2191}")
        .replace("ArrowRight", "\u{2192}")
        .replace("ArrowDown", "\u{2193}")
}

impl App {
    pub fn binding(&self, id: &str) -> &str {
        let (_, _, default, _) = KEYS.iter().find(|k| k.0 == id).expect("a known action");
        let changed = self.cfg.settings.keys.get(id);
        changed.map_or(default, String::as_str)
    }

    pub(super) fn key_pressed(&mut self, combo: String, repeat: bool) -> Task<Message> {
        if let Some(action) = self.recording {
            return self.record_key(action, combo);
        }
        let open = self.session.is_some() && self.modal.is_none();
        let help = self.session.is_some() && matches!(self.modal, Some((_, modal::SHORTCUTS)));
        let action = KEYS.iter().find(|(id, ..)| {
            let allowed = open || matches!(*id, "close" | "quit") || help && *id == "shortcuts";
            allowed && self.binding(id) == combo
        });
        let key = match combo.starts_with("C+") {
            true => "",
            false => combo.rsplit('+').next().unwrap_or_default(),
        };
        let message = match (action, key) {
            (Some((.., message)), _) => message(),
            (_, "ArrowUp" | "ArrowDown") if self.quick.is_some() => {
                let count = crate::pages::quick(self).len().max(1);
                let step = if key == "ArrowUp" { count - 1 } else { 1 };
                self.quick_at = (self.quick_at + step) % count;
                let y = (self.quick_at as f32 * 64.0 - 200.0).max(0.0);
                return op::scroll_to("quick list", AbsoluteOffset { x: 0.0, y });
            }
            (_, "Tab") => return self.focus_move(combo.contains("Shift+")),
            (_, "ArrowUp") if open => Message::Arrow(true),
            (_, "ArrowDown") if open => Message::Arrow(false),
            (_, "Enter") if open && self.menu.is_none() => match self.sel.clone() {
                Some((key, row)) => Message::PlayAt(key, row),
                None => return Task::none(),
            },
            (_, "Delete" | "Backspace") if open && self.menu.is_none() => Message::DeleteSel,
            _ => return Task::none(),
        };
        let repeats = matches!(
            message,
            Message::Step(..)
                | Message::Arrow(_)
                | Message::Prev
                | Message::Next(_)
                | Message::Back
                | Message::Fwd
                | Message::CloseWindow
        );
        Task::batch((repeats || !repeat).then(|| self.update(message)))
    }

    fn record_key(&mut self, action: &'static str, combo: String) -> Task<Message> {
        self.recording = None;
        let fixed = ["Tab", "Shift+Tab", "Enter", "Delete", "Backspace"];
        if combo.starts_with("Arrow") || fixed.contains(&&*combo) {
            return Task::none();
        }
        for (other, ..) in &KEYS {
            if *other != action && self.binding(other) == combo {
                let keys = &mut self.cfg.settings.keys;
                keys.insert((*other).into(), String::new());
            }
        }
        self.cfg.settings.keys.insert(action.into(), combo);
        self.persist()
    }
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
            (a.menu, a.modal) = (None, Some((Arc::from(""), modal::QUICK)));
            (a.quick, a.quick_at) = (Some(String::new()), 0);
            op::focus("layer")
        })
    }),
    ("search", "Search", "C+L", || {
        task(|a| {
            let open = !a.route.starts_with("search");
            let open = open.then(|| a.update(Message::Nav("search".into())));
            Task::batch(open.into_iter().chain([op::focus("search")]))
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
            Some((_, modal::SHORTCUTS)) => a.modal = None,
            _ => a.modal = Some((Arc::from(""), modal::SHORTCUTS)),
        })
    }),
    ("close", "Close the window", "C+W", || Message::CloseWindow),
    ("quit", "Quit", "C+Q", || Message::Close),
    ("log_out", "Log out", "Alt+Shift+F6", || Message::LogOut),
    ("toggle", "Play or pause", "Space", || Message::Toggle),
    ("like", "Like the current song", "Alt+Shift+B", || {
        task(|a| {
            let Some(song) = a.current_song().filter(|s| s.url.is_empty()) else {
                return Task::none();
            };
            let like = !a.is_starred(&song.id, song.starred);
            let message = Message::Star(SONGS, vec![song.id.clone()], like);
            a.update(message)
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
        Message::Panel(panel::PLAYING)
    }),
    ("queue", "Queue", "Alt+Shift+Q", || {
        Message::Panel(panel::QUEUE)
    }),
];

pub static DOWN: AtomicBool = AtomicBool::new(false);
pub static STILL: AtomicBool = AtomicBool::new(false);
pub static MODS: AtomicU32 = AtomicU32::new(0);
pub static CURSOR: AtomicU64 = AtomicU64::new(0);
pub static SHIFT: AtomicU64 = AtomicU64::new(0);
pub static ANCHOR: Mutex<iced::Rectangle> =
    Mutex::new(iced::Rectangle::new(iced::Point::ORIGIN, iced::Size::ZERO));

pub fn cursor() -> (f32, f32) {
    point(CURSOR.load(Relaxed))
}

pub fn bits(x: f32, y: f32) -> u64 {
    u64::from(x.to_bits()) << 32 | u64::from(y.to_bits())
}

pub fn point(bits: u64) -> (f32, f32) {
    let (x, y) = ((bits >> 32) as u32, bits as u32);
    (f32::from_bits(x), f32::from_bits(y))
}
