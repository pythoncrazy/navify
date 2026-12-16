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
    let command = match cfg!(target_os = "macos") {
        true => "Cmd+",
        false => "Ctrl+",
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

    pub(super) fn key_pressed(&mut self, combo: String, repeat: bool) -> Effect {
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
            (_, "ArrowUp" | "ArrowDown") if self.quick_text.is_some() => {
                let count = crate::pages::quick(self).len().max(1);
                let step = if key == "ArrowUp" { count - 1 } else { 1 };
                self.quick_row = (self.quick_row + step) % count;
                let y = (self.quick_row as f32 * 64.0 - 200.0).max(0.0);
                return Some(op::scroll_to("quick list", AbsoluteOffset { x: 0.0, y }));
            }
            (_, "Tab") => return Some(self.focus_move(combo.contains("Shift+"))),
            (_, "ArrowUp" | "ArrowDown") if open => {
                let mut mods = Modifiers::empty();
                mods.set(Modifiers::SHIFT, combo.contains("Shift+"));
                Message::Arrow(key == "ArrowUp", mods)
            }
            (_, "Enter") if open && self.menu.is_none() => {
                let (key, row) = self.selection.clone()?;
                Message::PlayAt(key, row)
            }
            (_, "Delete" | "Backspace") if open && self.menu.is_none() => {
                task(App::delete_selected)
            }
            _ => return None,
        };
        let repeats = matches!(
            message,
            Message::Step(..)
                | Message::Arrow(..)
                | Message::Prev
                | Message::Next(_)
                | Message::Back
                | Message::Forward
                | Message::CloseWindow
        );
        (repeats || !repeat).then(|| self.update(message))
    }

    fn record_key(&mut self, action: &'static str, combo: String) -> Effect {
        self.recording = None;
        let fixed = ["Tab", "Shift+Tab", "Enter", "Delete", "Backspace"];
        if combo.starts_with("Arrow") || fixed.contains(&&*combo) {
            return None;
        }
        for (other, ..) in &KEYS {
            if *other != action && self.binding(other) == combo {
                let keys = &mut self.cfg.settings.keys;
                keys.insert((*other).into(), String::new());
            }
        }
        self.cfg.settings.keys.insert(action.into(), combo);
        Some(self.persist())
    }

    fn open_quick_search(&mut self) -> Task<Message> {
        (self.menu, self.modal) = (None, Some((Arc::from(""), modal::QUICK)));
        (self.quick_text, self.quick_row) = (Some(String::new()), 0);
        op::focus("layer")
    }

    fn focus_search(&mut self) -> Effect {
        let open = !self.route.starts_with("search");
        let open = open.then(|| self.update(Message::Nav("search".into())));
        batch![open, op::focus("search")]
    }

    fn focus_filter(&mut self) -> Effect {
        let id = match self.route.as_str() {
            "settings" => "setfind",
            route if route.starts_with("playlist:") => "plfind",
            _ => return None,
        };
        self.playlist_search.get_or_insert_default();
        batch![self.scroll_to(0.0), op::focus(id)]
    }

    fn focus_library(&mut self) -> Task<Message> {
        self.cfg.settings.lib_collapsed = false;
        self.library_search.get_or_insert_default();
        op::focus("libfind")
    }

    fn toggle_shortcuts(&mut self) {
        let open = matches!(self.modal, Some((_, modal::SHORTCUTS)));
        self.modal = (!open).then(|| (Arc::from(""), modal::SHORTCUTS));
    }

    fn like_current(&mut self) -> Effect {
        let song = self.current_song().filter(|s| s.url.is_empty())?;
        let like = !self.is_starred(&song.id, song.starred);
        let message = Message::Star(SONGS, vec![song.id.clone()], like);
        Some(self.update(message))
    }
}

pub type KeyAction = (&'static str, &'static str, &'static str, fn() -> Message);
pub const KEY_GROUPS: [(&str, usize); 4] = [
    ("Basic", 11),
    ("Playback", 10),
    ("Navigation", 4),
    ("Layout", 3),
];

macro_rules! keys {
    ($($id:literal, $label:literal, $combo:literal => $message:expr;)+) => {
        pub const KEYS: [KeyAction; 28] = [$(($id, $label, $combo, || $message)),+];
    };
}

keys! {
    "new_playlist", "Create new playlist", "C+N" => Message::CreatePlaylist(String::new(), Vec::new());
    "quick", "Quick search", "C+K" => task(App::open_quick_search);
    "search", "Search", "C+L" => task(App::focus_search);
    "select_all", "Select all", "C+A" => task(App::select_all);
    "filter", "Filter", "C+F" => task(App::focus_filter);
    "library_search", "Search in Your Library", "C+Alt+F" => task(App::focus_library);
    "settings", "Settings", "C+," => Message::Nav("settings".into());
    "shortcuts", "Keyboard shortcuts", "C+/" => act(App::toggle_shortcuts);
    "close", "Close the window", "C+W" => Message::CloseWindow;
    "quit", "Quit", "C+Q" => Message::Close;
    "log_out", "Log out", "Alt+Shift+F6" => Message::LogOut;
    "toggle", "Play or pause", "Space" => Message::Toggle;
    "like", "Like the current song", "Alt+Shift+B" => task(App::like_current);
    "shuffle", "Shuffle", "C+S" => Message::Shuffle;
    "repeat", "Repeat", "C+R" => act(App::repeat);
    "prev", "Previous track", "C+ArrowLeft" => Message::Prev;
    "next", "Next track", "C+ArrowRight" => Message::Next(true);
    "seek_back", "Seek backward", "Shift+ArrowLeft" => Message::Step(false, -1.0);
    "seek_fwd", "Seek forward", "Shift+ArrowRight" => Message::Step(false, 1.0);
    "vol_up", "Volume up", "C+ArrowUp" => Message::Step(true, 1.0);
    "vol_down", "Volume down", "C+ArrowDown" => Message::Step(true, -1.0);
    "home", "Home", "Alt+Shift+H" => Message::Nav("home".into());
    "back", "Go back", "Alt+ArrowLeft" => Message::Back;
    "forward", "Go forward", "Alt+ArrowRight" => Message::Forward;
    "liked", "Liked Songs", "Alt+Shift+S" => Message::Nav("liked".into());
    "library", "Collapse Your Library", "Alt+Shift+L" => act(App::lib_collapse);
    "now_playing", "Now playing view", "Alt+Shift+J" => Message::Panel(panel::PLAYING);
    "queue", "Queue", "Alt+Shift+Q" => Message::Panel(panel::QUEUE);
}

pub static DOWN: AtomicBool = AtomicBool::new(false);
pub static STILL: AtomicBool = AtomicBool::new(false);
pub static MODS: AtomicU32 = AtomicU32::new(0);
pub fn pressed_mods() -> Modifiers {
    Modifiers::from_bits_truncate(MODS.load(Relaxed))
}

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
