use super::*;
use crate::view::dialog::{QUICK_LIST, QUICK_ROW};

pub(super) fn key_event(
    key: &Key,
    physical: Physical,
    mods: Modifiers,
    repeat: bool,
    status: iced::event::Status,
) -> Option<Message> {
    use iced::keyboard::key::{Code, Named::*};
    const SIGNS: [(Code, char); 11] = crate::theme::pairs! {
        Code::Comma => ',', Code::Period => '.', Code::Slash => '/', Code::Semicolon => ';',
        Code::Quote => '\'', Code::BracketLeft => '[', Code::BracketRight => ']',
        Code::Minus => '-', Code::Equal => '=', Code::Backquote => '`', Code::Backslash => '\\'
    };
    let name = match key {
        Key::Named(
            Shift | Control | Alt | AltGraph | Super | Meta | Hyper | Symbol | SymbolLock | Fn
            | FnLock | CapsLock | NumLock | ScrollLock,
        )
        | Key::Unidentified => return None,
        Key::Named(n) => format!("{n:?}"),
        Key::Character(c) => {
            let sign = SIGNS.iter().find(|s| Physical::Code(s.0) == physical);
            let latin = key.to_latin(physical).or(sign.map(|s| s.1));
            latin.map_or_else(|| c.to_uppercase(), |c| c.to_uppercase().collect())
        }
    };
    let on = [mods.command(), mods.alt(), mods.shift()];
    let held = ["C+", "Alt+", "Shift+"].into_iter().zip(on);
    let held = held.filter(|x| x.1).map(|x| x.0);
    let combo = held.chain([&*name]).collect::<String>();
    let alt = mods.alt() && matches!(key, Key::Named(_)) && !cfg!(target_os = "macos");
    match status {
        _ if PICKED.swap(false, Relaxed) => None,
        _ if combo == "Escape" => Some(Message::MenuClose),
        iced::event::Status::Captured if !alt => None,
        _ => Some(Message::Key(combo, repeat)),
    }
}

pub fn fixed(combo: &str) -> bool {
    let keys = "Escape Tab Enter Delete Backspace ArrowUp ArrowDown";
    let bare = combo.strip_prefix("Shift+").unwrap_or(combo);
    combo.starts_with("Arrow") || keys.split(' ').any(|key| key == bare)
}

pub fn key_label(combo: &str) -> String {
    let command = either(cfg!(target_os = "macos"), "Cmd+", "Ctrl+");
    combo
        .replace("C+", command)
        .replace("ArrowLeft", "\u{2190}")
        .replace("ArrowUp", "\u{2191}")
        .replace("ArrowRight", "\u{2192}")
        .replace("ArrowDown", "\u{2193}")
}

impl App {
    pub fn binding(&self, id: &str) -> &str {
        let key = KEYS.iter().find(|k| k.id == id).expect("a known action");
        key.binding(&self.cfg.settings)
    }

    pub(super) fn key_pressed(&mut self, combo: String, repeat: bool) -> Effect {
        if repeat && self.recorded == combo {
            return None;
        }
        self.recorded.clear();
        let binding = |k: &KeyAction| k.binding(&self.cfg.settings);
        if let Some(action) = self.recording.take()
            && !fixed(&combo)
        {
            let taken = KEYS.iter().filter(|key| binding(key) == combo);
            let taken: Vec<_> = taken.map(|key| (key.id.into(), String::new())).collect();
            self.recorded.clone_from(&combo);
            let keys = &mut self.cfg.settings.keys;
            keys.extend(taken);
            keys.insert(action.into(), combo);
            keys.retain(|id, combo| KEYS.iter().all(|key| key.id != id || key.combo != combo));
            return Some(self.persist());
        }
        let open = self.session.is_some() && self.modal.is_none();
        let no_layer = open && self.menu.is_none();
        let help = self.session.is_some() && matches!(self.modal, Some((_, modal::SHORTCUTS)));
        let action = KEYS.iter().find(|k| {
            let id = k.id;
            let allowed = open || matches!(id, "close" | "quit") || help && id == "shortcuts";
            allowed && binding(k) == combo
        });
        let last = combo.rsplit('+').next().unwrap_or_default();
        let key = either(combo.starts_with("C+") || combo.contains("Alt+"), "", last);
        let message = match (action, key) {
            (Some(KeyAction { message, .. }), _) => {
                self.menu = None;
                message()
            }
            (_, "ArrowUp" | "ArrowDown") if self.search.quick.is_some() => {
                let (rows, at) = crate::pages::quick(self);
                let count = rows.len().max(1);
                let at = (at + either(key == "ArrowUp", count - 1, 1)) % count;
                self.search.quick_pick = rows.get(at).map(|found| (found.kind, found.id.into()));
                let top = iced::Point::new(0.0, at as f32 * QUICK_ROW);
                let row = iced::Rectangle::new(top, iced::Size::new(0.0, QUICK_ROW));
                let reveal = Focus::reveal(QUICK_LIST, row);
                return Some(iced::advanced::widget::operate(reveal));
            }
            (_, "Tab") => return Some(self.focus_move(combo.contains("Shift+"))),
            (_, "ArrowUp" | "ArrowDown") if open => {
                let mut mods = Modifiers::empty();
                mods.set(Modifiers::SHIFT, combo.contains("Shift+"));
                Message::Arrow(key == "ArrowUp", mods)
            }
            (_, "Enter") if no_layer => {
                let (key, row) = self.selection.at.clone()?;
                Message::PlayAt(key, row)
            }
            (_, "Delete" | "Backspace") if no_layer => task(App::delete_selected),
            _ => return None,
        };
        use Message as M;
        let repeats = matches!(message, M::Step(..) | M::Arrow(..) | M::Prev | M::Next(_));
        let repeats = repeats || matches!(message, M::Back | M::Forward | M::CloseWindow);
        (repeats || !repeat).then(|| self.handle(message)).flatten()
    }

    fn open_quick_search(&mut self) -> Effect {
        (self.menu, self.modal) = (None, Some((Arc::from(""), modal::QUICK)));
        (self.search.quick, self.search.quick_pick) = (Some(String::new()), None);
        batch![op::focus("layer"), self.request("home", 0)]
    }

    fn focus_search(&mut self) -> Effect {
        let route = either(self.route.starts_with("search"), &*self.route, "search");
        let focus = op::focus("search").chain(op::select_all("search"));
        batch![self.nav(route.into()), focus]
    }

    fn focus_filter(&mut self) -> Effect {
        let id = match self.route.as_str() {
            "settings" => "setfind",
            route if route.starts_with("playlist:") => "plfind",
            _ => return None,
        };
        self.search.page.get_or_insert_default();
        let height = self.scroll().1;
        self.scrolls.insert(self.route.clone(), (0.0, height));
        batch![self.set_full(false), self.scroll_to(0.0), op::focus(id)]
    }

    fn focus_library(&mut self) -> Effect {
        let collapsed = std::mem::replace(&mut self.cfg.settings.lib_collapsed, false);
        if self.library_is_narrow() {
            self.cfg.settings.lib_collapsed = collapsed;
            return None;
        }
        self.search.library.get_or_insert_default();
        batch![self.set_full(false), op::focus("libfind")]
    }

    fn toggle_shortcuts(&mut self) {
        let open = matches!(self.modal, Some((_, modal::SHORTCUTS)));
        self.modal = (!open).then(|| (Arc::from(""), modal::SHORTCUTS));
    }

    fn like_current(&mut self) -> Effect {
        let song = self.current_song().filter(|s| s.url.is_empty())?;
        let like = !self.star_state(SONG, &song.id).unwrap_or(song.starred);
        self.set_starred(SONG, vec![song.id.clone()], like)
    }
}

pub struct KeyAction {
    pub id: &'static str,
    pub label: &'static str,
    pub combo: &'static str,
    pub message: fn() -> Message,
}

impl KeyAction {
    pub(crate) fn binding<'a>(&self, settings: &'a config::Settings) -> &'a str {
        let changed = settings.keys.get(self.id);
        changed.map_or(self.combo, String::as_str)
    }
}

pub const KEY_GROUPS: [(&str, usize); 4] =
    crate::theme::pairs! { "Basic" => 11, "Playback" => 10, "Navigation" => 4, "Layout" => 3 };

macro_rules! keys {
    ($($id:literal, $label:literal, $combo:literal => $message:expr;)+) => {
        pub const KEYS: [KeyAction; 28] =
            [$(KeyAction { id: $id, label: $label, combo: $combo, message: || $message }),+];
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
pub static PICKED: AtomicBool = AtomicBool::new(false);
pub static MODS: AtomicU32 = AtomicU32::new(0);
pub fn pressed_mods() -> Modifiers {
    Modifiers::from_bits_truncate(MODS.load(Relaxed))
}

pub static CURSOR: AtomicU64 = AtomicU64::new(u64::MAX);
pub static SHIFT: AtomicU64 = AtomicU64::new(0);
pub static ANCHOR: Mutex<iced::Rectangle> =
    Mutex::new(iced::Rectangle::new(iced::Point::ORIGIN, iced::Size::ZERO));

pub fn cursor() -> (f32, f32) {
    let raw = CURSOR.load(Relaxed);
    either(raw == u64::MAX, (0.0, 0.0), point(raw))
}

pub fn bits(x: f32, y: f32) -> u64 {
    u64::from(x.to_bits()) << 32 | u64::from(y.to_bits())
}

pub fn point(bits: u64) -> (f32, f32) {
    let (x, y) = ((bits >> 32) as u32, bits as u32);
    (f32::from_bits(x), f32::from_bits(y))
}
