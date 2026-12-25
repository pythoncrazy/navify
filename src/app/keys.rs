use iced::advanced::widget::operate;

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
    let flags = [
        ("C+", mods.command()),
        ("Alt+", mods.alt()),
        ("Shift+", mods.shift()),
    ];
    let combo: String = flags
        .into_iter()
        .filter(|x| x.1)
        .map(|x| x.0)
        .chain([&*name])
        .collect();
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
        match (action, key) {
            (Some(action), _) => {
                self.menu = None;
                const REPEATS: &str =
                    "close prev next seek_back seek_fwd vol_up vol_down back forward";
                let repeats = REPEATS.split(' ').any(|id| id == action.id);
                (repeats || !repeat).then(|| (action.run)(self)).flatten()
            }
            (_, "ArrowUp" | "ArrowDown") if self.search.quick.is_some() => {
                let (rows, at) = crate::pages::quick(self);
                let count = rows.len().max(1);
                let at = (at + either(key == "ArrowUp", count - 1, 1)) % count;
                self.search.quick_pick = rows.get(at).map(|found| (found.kind, found.id.into()));
                let top = iced::Point::new(0.0, at as f32 * QUICK_ROW);
                let row = iced::Rectangle::new(top, iced::Size::new(0.0, QUICK_ROW));
                Some(operate(Focus::reveal(QUICK_LIST, row)))
            }
            (_, "Tab") => Some(self.focus_move(combo.contains("Shift+"))),
            (_, "ArrowUp" | "ArrowDown") if open => {
                let mods = either(
                    combo.contains("Shift+"),
                    Modifiers::SHIFT,
                    Modifiers::empty(),
                );
                self.move_selection(key == "ArrowUp", mods)
            }
            (_, "Enter") if no_layer && !repeat => {
                let (key, row) = self.selection.at.clone()?;
                self.handle(Message::PlayAt(key, row))
            }
            (_, "Delete" | "Backspace") if no_layer && !repeat => self.delete_selected(),
            _ => None,
        }
    }
}

pub struct KeyAction {
    pub id: &'static str,
    pub label: &'static str,
    pub combo: &'static str,
    run: fn(&mut App) -> Effect,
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
    ($($id:literal, $label:literal, $combo:literal => |$a:ident| $run:expr;)+) => {
        pub const KEYS: [KeyAction; 28] =
            [$(KeyAction { id: $id, label: $label, combo: $combo, run: |$a| $run }),+];
    };
}

keys! {
    "new_playlist", "Create new playlist", "C+N" => |a| a.create_playlist(String::new(), Vec::new());
    "quick", "Quick search", "C+K" => |a| {
        a.modal = Some((Arc::from(""), modal::QUICK));
        (a.search.quick, a.search.quick_pick) = (Some(String::new()), None);
        batch![op::focus("layer"), a.request("home", 0)]
    };
    "search", "Search", "C+L" => |a| {
        let route = either(a.route.starts_with("search"), &*a.route, "search");
        batch![a.nav(route.into()), op::focus("search").chain(op::select_all("search"))]
    };
    "select_all", "Select all", "C+A" => |a| a.select_all();
    "filter", "Filter", "C+F" => |a| {
        let id = match a.route.as_str() {
            "settings" => "setfind",
            route if route.starts_with("playlist:") => "plfind",
            _ => return None,
        };
        a.search.page.get_or_insert_default();
        let height = a.scroll().1;
        a.scrolls.insert(a.route.clone(), (0.0, height));
        batch![a.set_full(false), a.scroll_to(0.0), op::focus(id)]
    };
    "library_search", "Search in Your Library", "C+Alt+F" => |a| {
        let collapsed = std::mem::replace(&mut a.cfg.settings.lib_collapsed, false);
        if a.library_is_narrow() {
            a.cfg.settings.lib_collapsed = collapsed;
            return None;
        }
        a.search.library.get_or_insert_default();
        batch![a.set_full(false), op::focus("libfind")]
    };
    "settings", "Settings", "C+," => |a| a.nav("settings".into());
    "shortcuts", "Keyboard shortcuts", "C+/" => |a| {
        let open = matches!(a.modal, Some((_, modal::SHORTCUTS)));
        a.modal = (!open).then(|| (Arc::from(""), modal::SHORTCUTS));
        None
    };
    "close", "Close the window", "C+W" => |a| a.close_window();
    "quit", "Quit", "C+Q" => |a| a.quit();
    "log_out", "Log out", "Alt+Shift+F6" => |a| a.log_out();
    "toggle", "Play or pause", "Space" => |a| a.toggle();
    "like", "Like the current song", "Alt+Shift+B" => |a| {
        let song = a.current_song().filter(|s| s.url.is_empty())?;
        let like = !a.star_state(SONG, &song.id).unwrap_or(song.starred);
        a.set_starred(SONG, vec![song.id.clone()], like)
    };
    "shuffle", "Shuffle", "C+S" => |a| a.toggle_shuffle();
    "repeat", "Repeat", "C+R" => |a| { a.repeat(); None };
    "prev", "Previous track", "C+ArrowLeft" => |a| a.handle(Message::Prev);
    "next", "Next track", "C+ArrowRight" => |a| a.handle(Message::Next(true));
    "seek_back", "Seek backward", "Shift+ArrowLeft" => |a| a.handle(Message::Step(false, -1.0));
    "seek_fwd", "Seek forward", "Shift+ArrowRight" => |a| a.handle(Message::Step(false, 1.0));
    "vol_up", "Volume up", "C+ArrowUp" => |a| a.handle(Message::Step(true, 1.0));
    "vol_down", "Volume down", "C+ArrowDown" => |a| a.handle(Message::Step(true, -1.0));
    "home", "Home", "Alt+Shift+H" => |a| a.nav("home".into());
    "back", "Go back", "Alt+ArrowLeft" => |a| a.handle(Message::Back);
    "forward", "Go forward", "Alt+ArrowRight" => |a| a.handle(Message::Forward);
    "liked", "Liked Songs", "Alt+Shift+S" => |a| a.nav("liked".into());
    "library", "Collapse Your Library", "Alt+Shift+L" => |a| { a.lib_collapse(); None };
    "now_playing", "Now playing view", "Alt+Shift+J" => |a| a.handle(Message::Panel(panel::PLAYING));
    "queue", "Queue", "Alt+Shift+Q" => |a| a.handle(Message::Panel(panel::QUEUE));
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
