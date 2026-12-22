use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
    sync::{Arc, LazyLock, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

use iced::keyboard::{Key, Modifiers, key::Physical};
use iced::widget::operation::{self as op, AbsoluteOffset};
use iced::{Color, Task, widget::image, widget::text_editor, window};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::api::{Album, Artist, Id, Info, Playlist, Session, Song, Trio, off};
use crate::config::{self, Config};
use crate::media;
use crate::theme::either;

macro_rules! batch {
    ($($task:expr),+ $(,)?) => {
        Some(Task::batch([$(Effect::from($task)),+].into_iter().flatten()))
    };
}

#[macro_use]
mod cache;
pub(crate) mod catalog;
mod controls;
mod covers;
mod decode;
mod edits;
mod keys;
mod layout;
mod lyrics;
mod menus;
mod nav;
mod palette;
mod playback;
mod playlist_view;
mod playlists;
mod queue;
mod select;
mod session;
mod snapshot;
mod window_state;

pub use select::Selection;
pub use {cache::*, catalog::*, covers::*, keys::*, lyrics::*, queue::*, session::*};
use {controls::*, decode::*, edits::*, layout::*, menus::*, nav::*, playback::*, playlists::*};
use {playlist_view::*, snapshot::*, window_state::*};

pub const ICON: &[u8] = include_bytes!("../assets/icons/hicolor/256x256/apps/navify.png");

pub const ARTIST: usize = 0;
pub const ALBUM: usize = 1;
pub const SONG: usize = 2;
pub const PLAYLIST: usize = 3;

pub const SONGS_TAB: usize = 1;
pub const LYRICS_TAB: usize = 5;
const COVER_DISK: u64 = 300 << 20;
const RESTART_SECS: f32 = 3.0;
const TOAST_SECS: f32 = 3.0;

pub mod panel {
    pub const PLAYING: u8 = 1;
    pub const QUEUE: u8 = 2;
    pub const DEVICES: u8 = 3;
    pub const ADD: u8 = 4;
}

pub mod modal {
    pub const EDIT: u8 = 1;
    pub const DELETE: u8 = 2;
    pub const SHORTCUTS: u8 = 3;
    pub const REPLACE_QUEUE: u8 = 4;
    pub const SONG: u8 = 5;
    pub const ARTIST: u8 = 6;
    pub const DUPLICATE: u8 = 7;
    pub const QUICK: u8 = 8;
}

type Sidebar = (u8, u8, String, Vec<String>);
type Timer = Option<iced::task::Handle>;
type Effect = Option<Task<Message>>;
type Action = dyn Fn(&mut App) -> Effect + Send + Sync;

#[derive(Clone, Default)]
pub enum MenuKind {
    Song(Vec<Song>, Option<(&'static str, Message)>),
    Album(Box<Album>),
    Artist(Artist),
    Playlist(Playlist),
    #[default]
    User,
    Create,
    View,
    Columns,
    Disc,
    LibSort,
}

#[derive(Clone, Default)]
pub struct Menu {
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
    pub kind: MenuKind,
    pub sub: u8,
    pub sub_y: f32,
    pub find: String,
    pub row: String,
}

pub fn task<T: Into<Effect>>(f: impl Fn(&mut App) -> T + Send + Sync + 'static) -> Message {
    Message::Do(Arc::new(move |a| f(a).into()))
}

pub fn act(f: impl Fn(&mut App) + Send + Sync + 'static) -> Message {
    task(move |a| {
        f(a);
        Effect::None
    })
}

pub fn set<T: Clone + Send + Sync + 'static>(f: fn(&mut config::Settings, T), v: T) -> Message {
    task(move |a| {
        let old = a.cfg.settings.clone();
        f(&mut a.cfg.settings, v.clone());
        a.settings(old)
    })
}

fn scan_devices() -> Task<Message> {
    Task::perform(off(navify_audio::devices), |devices| {
        Message::Loaded("devices".into(), 0, devices.map(|v| Arc::new(v) as AnyData))
    })
}

fn blocking<E: std::fmt::Display + Send + 'static>(
    fail: &'static str,
    f: impl FnOnce() -> Result<(), E> + Send + 'static,
) -> Task<Message> {
    Task::perform(off(f), move |result| match result {
        Ok(()) => Message::Noop,
        Err(e) => {
            let note = format!("{fail}{e:#}");
            task(move |a| a.toast(&note))
        }
    })
}

static SAVES: AtomicU64 = AtomicU64::new(1);

fn save_newest<E>(file: &str, n: u64, save: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
    const FILES: [&str; 4] = ["config", "index", "data", "order"];
    static SAVED: [Mutex<u64>; 4] = [const { Mutex::new(0) }; 4];
    let file = FILES.iter().position(|f| *f == file).expect("a known file");
    let mut saved = SAVED[file].lock().expect("save lock");
    if n > *saved {
        save()?;
        *saved = n;
    }
    Ok(())
}

pub(crate) fn later(secs: f32, m: Message) -> Task<Message> {
    let wait = async move { tokio::time::sleep(Duration::from_secs_f32(secs)).await };
    Task::perform(wait, move |()| m)
}

fn stoppable(task: Task<Message>, timer: &mut Timer) -> Task<Message> {
    let (task, handle) = task.abortable();
    *timer = Some(handle.abort_on_drop());
    task
}

type Receiver = Mutex<Option<UnboundedReceiver<Message>>>;
static CH: LazyLock<(UnboundedSender<Message>, Receiver)> = LazyLock::new(|| {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    (tx, Mutex::new(Some(rx)))
});

#[derive(Clone)]
pub enum Message {
    Loaded(String, usize, PageResult),
    Nav(String),
    Back,
    Forward,
    Play(Vec<Song>, usize, String, f32),
    PlayQueue(usize),
    Toggle,
    Prev,
    Next(bool),
    Seek(f32),
    Shuffle,
    Volume(f32),
    Step(bool, f32),
    Star(usize, Vec<Id>, bool),
    RemoveFromQueue(usize),
    MenuBelow(Box<Message>, f32, f32),
    MenuClose,
    AddToPlaylist(Id, Vec<Id>),
    LibraryMenu(String),
    CreatePlaylist(String, Vec<Id>),
    Radio(Id),
    Panel(u8),
    Drag(Option<u8>),
    LogOut,
    UseServer(String),
    Do(Arc<Action>),
    Close,
    Noop,
    EditPlaylist(Id, String, String, bool),
    Modal(Id, u8),
    PlayPage(String, u8),
    Warm(String),
    RowMenu(String, usize),
    PlayAt(String, usize),
    Arrow(bool, Modifiers),
    ShowWindow,
    CloseWindow,
    Minimized(window::Id),
    Window(window::Id, window::Event),
    Key(String, bool),
    Confirm,
}

#[derive(Default)]
pub struct App {
    pub session: Option<Session>,
    pub cfg: Config,
    pub login: Login,
    renewal: Renewal,

    pub route: String,
    pub history: History,
    pub scrolls: HashMap<String, (f32, f32)>,
    pub at: Cell<f32>,
    warm: Warm,

    pub pages: Pages,
    pub(crate) edits: Edits,
    pub covers: Covers,
    pub(crate) catalog: Option<Catalog>,
    index_due: Option<Instant>,
    prefetch: Timer,
    trim: Timer,
    home_wait: Option<bool>,

    player: Option<navify_audio::Player>,
    pub queue: Queue,
    pub source: Source,
    pub repeat: u8,
    pub playing: bool,
    loaded: bool,
    pub position: f32,
    pub seek_preview: Option<f32>,
    pub volume: f32,
    pub muted: bool,
    pub loud: f32,
    pub sleep: Option<(u16, Option<Instant>)>,
    pub recent: Vec<Song>,
    listening: Listening,
    saving: QueueSave,
    play_seq: u64,
    play_stop: Timer,
    held: bool,
    queue_rest: Timer,

    media: Option<media::MediaControls>,
    os: OsMedia,
    tray: Option<Box<dyn Any>>,
    pub tray_host: bool,
    awake: bool,
    side_shown: u8,
    power: Option<std::sync::mpsc::Sender<bool>>,
    window: Window,
    pub hidden: bool,
    pub full: bool,

    pub search: Search,
    pub lyrics: LyricsLoad,

    pub panel: u8,
    drag: Option<u8>,
    pub queue_drag: Option<(usize, usize)>,
    queue_y: [Cell<f32>; 2],
    pub recent_tab: bool,
    pub lyric: bool,
    pub lib_filter: u8,
    pub lib_scroll: Cell<f32>,
    pub(crate) sidebar: PageIndex<Sidebar, Vec<u32>>,

    pub menu: Option<Menu>,
    pub modal: Option<(Id, u8)>,
    pub held_message: Option<Message>,
    pub recording: Option<&'static str>,
    recorded: String,
    pub toast: Option<(u64, String)>,
    toast_seq: u64,
    last_warning: Option<String>,

    pub selection: Selection,
    pub hover: Option<String>,
    pub form: PlaylistForm,
    pub playlist_sort: u8,
    playlist_view: PlaylistView,
    pub artist: ArtistView,
    headers: PageIndex<(), DiscHeaders>,
}

impl App {
    pub fn new(cfg: Config) -> Self {
        let mut servers = cfg.servers.iter();
        let active = servers.find(|s| cfg.active.as_ref() == Some(&s.id));
        let session = active.cloned().map(Session::new);
        let cache = session.as_ref().and_then(|s| load_pages(&s.server.id));
        let route = session.as_ref().map_or("login", |_| "home").to_string();
        let runtime = tokio::runtime::Handle::try_current().ok();
        let player = runtime.map(|runtime| {
            let (player, mut events) =
                navify_audio::Player::new(runtime.clone(), Session::client());
            player.set_device(&cfg.settings.device);
            runtime.spawn(async move {
                while let Some((plays, event)) = events.recv().await {
                    let message = task(move |a| a.audio_event(plays, event.clone()));
                    let _ = CH.0.send(message);
                }
            });
            player
        });
        Self {
            pages: Pages {
                cache: cache.unwrap_or_default(),
                ..Pages::default()
            },
            session,
            player,
            volume: cfg.settings.volume,
            loud: cfg.settings.volume,
            queue: Queue {
                shuffle: cfg.settings.shuffle.then(Vec::new),
                ..Queue::default()
            },
            repeat: cfg.settings.repeat,
            cfg,
            history: History::new(&route),
            route,
            ..Self::default()
        }
    }

    pub fn boot() -> (Self, Task<Message>) {
        let mut app = Self::new(Config::load());
        let env = |key| std::env::var(key).ok();
        let open = app.open(app.cfg.settings.start_min);
        let start = if app.session.is_some() {
            batch![app.open_session(), app.load_extensions()]
        } else if let Some(url) = env("NAVIFY_URL")
            && let Some(user) = env("NAVIFY_USER")
            && let Some(pass) = env("NAVIFY_PASS")
        {
            app.login.busy = true;
            Some(login(url, user, pass))
        } else {
            app.show()
        };
        app.covers.wait = !app.pages.cache.is_empty();
        let tasks = [app.cache_size(Some(COVER_DISK)), open];
        (app, Task::batch(tasks.into_iter().chain(start)))
    }

    pub(crate) fn toast(&mut self, text: &str) -> Task<Message> {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast = Some((seq, text.to_string()));
        let clear = act(move |a| drop(a.toast.take_if(|t| t.0 == seq)));
        later(TOAST_SECS, clear)
    }

    fn warn(&mut self, error: String, prefix: &str) -> Effect {
        if self.last_warning.as_ref() == Some(&error) {
            return None;
        }
        let text = format!("{prefix}{error}");
        self.last_warning = Some(error);
        Some(self.toast(&text))
    }

    pub(crate) fn persist(&mut self) -> Task<Message> {
        (self.cfg.settings.shuffle, self.cfg.settings.repeat) =
            (self.queue.shuffled(), self.repeat);
        if let Some(s) = &self.session
            && let Some(saved) = self.cfg.servers.iter_mut().find(|v| v.id == s.server.id)
        {
            let (jwt, native) = (s.jwt(), saved.native);
            saved.clone_from(&s.server);
            (saved.jwt, saved.native) = (jwt, native);
        }
        let (cfg, n) = (self.cfg.clone(), SAVES.fetch_add(1, Relaxed));
        let save = move || save_newest("config", n, || cfg.save());
        blocking("Could not save the settings. ", save)
    }

    pub(crate) fn settings(&mut self, old: config::Settings) -> Task<Message> {
        self.menu = None;
        let new = &self.cfg.settings;
        macro_rules! changed {
            ($($field:ident),+) => { $(old.$field != new.$field)||+ };
        }
        let scrobble = changed!(scrobble, scrobble_by_time, scrobble_pct, scrobble_secs);
        let layout = changed!(disc_grid, zoom);
        let gain = changed!(replaygain, preamp_db, fallback_db, rg_clip);
        let lyrics = changed!(lyrics_search);
        if old.queue_sync && !new.queue_sync {
            self.saving.cancel();
        }
        if let Some(player) = &self.player {
            if changed!(device) {
                player.set_device(&new.device);
            }
            if (gain || changed!(transcode_format, transcode_max_bitrate))
                && let Some(song) = self.current_song()
            {
                player.set_gain(self.gain(song));
                self.queue_next_refresh();
            }
        }
        let ((w, h), max) = (self.view_size(), self.cfg.settings.maximized);
        let layout = layout.then(|| self.resized(w, h, max)).flatten();
        let listen = scrobble.then(|| self.listen(self.playing)).flatten();
        let lyrics = lyrics.then(|| self.load_lyrics()).flatten();
        let tasks = [layout, listen, lyrics, Some(self.persist())];
        Task::batch(tasks.into_iter().flatten())
    }

    pub(crate) fn panel_changed(&mut self) -> Effect {
        self.queue_drag = None;
        let native = self.session.as_ref().is_some_and(|s| s.server.native);
        let (queue, add) = (self.panel == panel::QUEUE, self.panel == panel::ADD);
        let load = native && (queue && self.recent_tab || add);
        let load = load.then(|| self.request("songs:recent", 0)).flatten();
        batch![load, self.scroll_side()]
    }

    pub(crate) fn clear_cache(&mut self) -> Task<Message> {
        use std::io::ErrorKind::{DirectoryNotEmpty, NotFound};
        let old = std::mem::take(&mut self.covers);
        (self.covers.want, self.covers.visible, self.os.art) = (old.want, old.visible, None);
        let remove = || loop {
            match std::fs::remove_dir_all(crate::api::cache_dir("")) {
                Err(e) if e.kind() == DirectoryNotEmpty => {}
                Err(e) if e.kind() != NotFound => return Err(e),
                _ => return Ok(()),
            }
        };
        let lyrics = task(|a| {
            (a.lyrics.head, a.lyrics.done) = Default::default();
            a.load_lyrics()
        });
        let size = self.cache_size(None).chain(Task::done(lyrics));
        blocking("Could not clear the cache. ", remove).chain(size)
    }

    pub fn update(&mut self, m: Message) -> Task<Message> {
        let had_art = self.os.art.is_some();
        let task = self.handle(m);
        let selection = self.selection.at.as_ref();
        let search = selection.is_some_and(|s| s.0.starts_with("search"));
        let last = self.selection.rows.last().copied().unwrap_or_default();
        let hidden = selection.is_some_and(|s| last >= self.shown_rows(&s.0));
        let grid = self.cfg.settings.disc_grid && self.route.starts_with("discography:");
        if search && self.search.tab != SONGS_TAB && self.menu.is_none() || hidden || grid {
            self.selection.clear();
        }
        self.trim_cache();
        self.update_playlist_view();
        let warm = self.warm_track();
        let awake = self.playing && self.cfg.settings.awake;
        if awake != self.awake {
            let spawn = || crate::power::spawn(CH.0.clone());
            let power = self.power.get_or_insert_with(spawn);
            power.send(awake).expect("the power thread runs");
            self.awake = awake;
        }
        if let Some(player) = &self.player {
            player.set_volume(if self.muted { 0.0 } else { self.volume });
            player.set_crossfade(self.cfg.settings.crossfade_secs);
        }
        let media = self.update_media(had_art);
        let side = self.side();
        let shown = std::mem::replace(&mut self.side_shown, side) != side;
        let about = shown.then(|| self.about());
        match (task, warm, media, about) {
            (task, None, None, None) => task.unwrap_or_else(Task::none),
            (task, warm, media, about) => {
                Task::batch([task, warm, media, about].into_iter().flatten())
            }
        }
    }

    fn confirm_first(&self, m: &Message) -> Option<(Id, u8)> {
        let settings = &self.cfg.settings;
        let replaces = match m {
            Message::Play(..) | Message::Radio(_) => true,
            Message::PlayAt(key, row) => {
                let songs = self.songs_of(key).map(|(songs, _)| songs);
                let playable = |songs: Rows<Song>| songs.get(*row).is_some_and(|s| !s.is_dir);
                settings.play_mode < 2 && *key != self.source.page && songs.is_none_or(playable)
            }
            Message::PlayPage(key, 0) => settings.play_mode < 2 && *key != self.source.page,
            Message::PlayPage(key, 1) => *key != self.source.page,
            Message::AddToPlaylist(id, ids) => {
                let ids: HashSet<_> = ids.iter().collect();
                let duplicate = self.playlist_ids(id)?.any(|id| ids.contains(id));
                return duplicate.then(|| (id.clone(), modal::DUPLICATE));
            }
            _ => false,
        };
        let ask = replaces && settings.confirm_queue && !self.queue.is_empty();
        ask.then(|| (Arc::from(""), modal::REPLACE_QUEUE))
    }

    fn hold_for_confirm(&mut self, m: Message, modal: (Id, u8)) -> Effect {
        let clicked = match &m {
            Message::PlayAt(key, row) => self.songs_of(key).and_then(|(songs, _)| {
                let id = songs.get(*row)?.id.clone();
                let copy = key
                    .starts_with("playlist:")
                    .then(|| songs.iter().take(*row).filter(|s| s.id == id).count());
                Some((id, copy))
            }),
            _ => None,
        };
        let held = match (m, clicked) {
            (Message::PlayAt(key, row), Some((id, copy))) => task(move |a| {
                let (songs, _) = a.songs_of(&key)?;
                let row = match copy {
                    None if songs.get(row).is_some_and(|s| s.id == id) => row,
                    _ => {
                        songs
                            .iter()
                            .enumerate()
                            .filter(|(_, s)| s.id == id)
                            .nth(copy.unwrap_or_default())?
                            .0
                    }
                };
                a.play_from(key.clone(), 0, Some(row))
            }),
            (m, _) => m,
        };
        (self.menu, self.modal, self.held_message) = (None, Some(modal), Some(held));
        Some(focus_modal())
    }

    fn handle(&mut self, m: Message) -> Effect {
        if self.modal.is_none()
            && let Some(modal) = self.confirm_first(&m)
        {
            return self.hold_for_confirm(m, modal);
        }
        match m {
            Message::Do(f) => f(self),
            Message::Noop => None,
            Message::Loaded(key, offset, result) => self.page_loaded(key, offset, result),
            Message::Confirm => {
                let held = self.held_message.take().map(|held| self.update(held));
                self.modal = None;
                held
            }

            Message::Nav(route) => self.nav(route),
            Message::Back | Message::Forward => {
                let step = if matches!(m, Message::Back) { -1 } else { 1 };
                self.history.at = self.history.step(step).filter(|_| self.modal.is_none())?;
                self.show()
            }
            Message::Warm(route) => self.warm_page(route),
            Message::Panel(_) if !self.side_room() => {
                Some(self.toast("The window is too narrow for this panel."))
            }
            Message::Panel(panel) => {
                self.queue_y = Default::default();
                self.panel = either(self.panel == panel && !self.full, 0, panel);
                let window = self.set_full(false);
                self.search.songs.take_if(|_| self.panel != panel::ADD);
                let devices = (self.panel == panel::DEVICES).then(scan_devices);
                let find = (self.panel == panel::ADD).then(|| op::focus("pladd"));
                batch![window, self.panel_changed(), devices, find]
            }
            Message::Drag(divider) => {
                self.drag = divider.filter(|_| DOWN.load(Relaxed));
                divider.is_none().then(|| self.persist())
            }

            Message::Play(songs, i, source, at) => {
                let source = Source::new(source, "");
                self.start(songs.into(), source, Some(i), self.queue.shuffled(), at)
            }
            Message::PlayPage(key, mode) => self.play_from(key, mode, None),
            Message::PlayAt(key, row) => self.play_from(key, 0, Some(row)),
            Message::PlayQueue(i) => {
                self.replace_play();
                self.play_index(i, 0.0)
            }
            Message::Radio(id) => self.start_radio(id),
            Message::Toggle => self.toggle(),
            Message::Prev => {
                let track = self.current_song().is_some_and(|s| s.url.is_empty());
                match self.queue.index.checked_sub(1) {
                    Some(i) if !track || self.pos() <= RESTART_SECS => self.play_index(i, 0.0),
                    _ => self.seek(0.0),
                }
            }
            Message::Next(manual) => match self.next_index(manual) {
                Some(next) => self.play_index(next, 0.0),
                None => self.stop_at(0),
            },
            Message::Seek(position) => self.seek(position),
            Message::Shuffle => self.toggle_shuffle(),
            Message::Volume(volume) => {
                (self.volume, self.cfg.settings.volume, self.muted) = (volume, volume, false);
                self.loud = either(volume > 0.0, volume, self.loud);
                None
            }
            Message::Step(true, steps) => {
                let volume = self.volume + steps * self.cfg.settings.vol_step / 100.0;
                self.handle(Message::Volume(volume.clamp(0.0, 1.0)))
            }
            Message::Step(false, n) => self.seek(self.pos() + n * self.cfg.settings.seek_secs),
            Message::RemoveFromQueue(i) => self.remove_from_queue(i),

            Message::Star(kind, ids, on) => self.set_starred(kind, ids, on),
            Message::CreatePlaylist(name, ids) => self.create_playlist(name, ids),
            Message::AddToPlaylist(id, ids) => self.add_to_playlist(id, ids),
            Message::EditPlaylist(id, name, text, public) => self.edit_info(id, name, text, public),

            Message::MenuBelow(open, dx, dy) => self.open_menu_below(*open, dx, dy),
            Message::MenuClose => self.close_layer(),
            Message::LibraryMenu(route) => {
                let kind = match route.split_once(':')? {
                    ("playlist", id) => MenuKind::Playlist(self.playlist(id)?.clone()),
                    ("album", id) => MenuKind::Album(self.find_album(id)?.clone().into()),
                    ("artist", id) => MenuKind::Artist(self.find_artist(id)?.clone()),
                    _ => return None,
                };
                self.open_menu(kind)
            }
            Message::RowMenu(key, row) => self.open_row_menu(key, row),
            Message::Modal(id, kind) => self.open_modal(id, kind),
            Message::Arrow(up, mods) => self.move_selection(up, mods),
            Message::Key(combo, repeat) => self.key_pressed(combo, repeat),

            Message::LogOut => self.log_out(),
            Message::UseServer(id) => self.use_server(id),

            Message::Window(id, _) | Message::Minimized(id) if self.window.id != Some(id) => None,
            Message::Window(id, event) => self.window_event(id, event),
            Message::Minimized(_) => {
                self.hidden = true;
                let to_tray = self.cfg.settings.min_tray && self.tray_host;
                to_tray.then(|| self.hide()).flatten()
            }
            Message::ShowWindow => Some(self.show_window()),
            Message::CloseWindow => self.close_window(),
            Message::Close => self.quit(),
        }
    }

    pub fn view(&self, _: iced::window::Id) -> iced::Element<'_, Message> {
        self.covers.frame.borrow_mut().clear();
        let body = crate::view::view(self);
        let new_covers = *self.covers.frame.borrow() != self.covers.shown;
        let changed = new_covers || (self.covers.wait && self.covers.disk_reads == 0);
        let load = !self.hidden && self.session.is_some() && changed;
        let line = crate::pages::lyric_line(self);
        let mode = crate::view::Mode::Root(self.cfg.settings.smooth, line, load);
        crate::view::wrap(body, mode)
    }

    pub fn title(&self) -> String {
        match self.current_song().filter(|_| self.playing) {
            Some(s) if s.artist.is_empty() => s.title.to_string(),
            Some(s) => format!("{} \u{2022} {}", s.title, s.artist),
            None => "Navify".into(),
        }
    }

    pub fn subscription(&self) -> iced::Subscription<Message> {
        use iced::event::listen_with;
        use iced::mouse::{Button, Event::*};
        use iced::{Event, Subscription, keyboard::Event::KeyPressed, window::Event as W};
        let input = listen_with(|event, status, id| match event {
            Event::Window(
                event @ (W::Focused
                | W::Unfocused
                | W::CloseRequested
                | W::Opened { .. }
                | W::Resized(_)
                | W::Rescaled(_)),
            ) => Some(Message::Window(id, event)),
            Event::Keyboard(KeyPressed {
                key,
                physical_key,
                modifiers,
                repeat,
                ..
            }) => key_event(&key, physical_key, modifiers, repeat, status),
            Event::Mouse(ButtonPressed(Button::Back)) => Some(Message::Back),
            Event::Mouse(ButtonPressed(Button::Forward)) => Some(Message::Forward),
            _ => None,
        });
        let messages = Subscription::run(|| {
            let rx = CH.1.lock().expect("event channel").take();
            let mut rx = rx.expect("one listener");
            iced::futures::stream::poll_fn(move |cx| rx.poll_recv(cx))
        });
        let divider = self.drag.map(|_| {
            listen_with(|event, _, _| match event {
                Event::Mouse(CursorMoved { position }) => {
                    Some(act(move |a| a.drag_divider(position.x)))
                }
                Event::Mouse(ButtonReleased(_)) => Some(Message::Drag(None)),
                _ => None,
            })
        });
        let queue_row = self.queue_drag.map(|_| {
            listen_with(|event, _, _| {
                matches!(event, Event::Mouse(ButtonReleased(_))).then(|| task(App::drop_queue_row))
            })
        });
        let lyrics = self.route == "lyrics" || self.side() == panel::PLAYING;
        let visible = self.playing && !self.hidden && !self.full && lyrics;
        let wait = || crate::pages::lyric_wait(self);
        let tick = visible.then(wait).flatten().map(|ms| {
            iced::time::every(Duration::from_millis(ms)).map(|_| act(|a| a.position = a.pos()))
        });
        let dynamic = [divider, queue_row, tick].into_iter().flatten();
        Subscription::batch([input, messages].into_iter().chain(dynamic))
    }
}

#[cfg(test)]
mod tests;
