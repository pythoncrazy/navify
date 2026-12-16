use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap, HashSet},
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
    sync::{Arc, LazyLock, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

use iced::keyboard::{Key, Modifiers};
use iced::widget::operation::{self as op, AbsoluteOffset};
use iced::{Color, Task, widget::image, widget::text_editor, window};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::api::{Album, Artist, Id, Info, Playlist, Session, Song, Trio, off};
use crate::config::{self, Config};
use crate::media;

macro_rules! batch {
    ($($task:expr),+ $(,)?) => {
        Some(Task::batch([$(Effect::from($task)),+].into_iter().flatten()))
    };
}

#[macro_use]
mod cache;
mod catalog;
mod controls;
mod covers;
mod edits;
mod keys;
mod layout;
mod menus;
mod nav;
mod palette;
mod playback;
mod queue;
mod select;
mod session;
mod shots;
mod window_state;

pub use {cache::*, catalog::*, covers::*, keys::*, queue::*, session::*};
use {controls::*, edits::*, layout::*, menus::*, nav::*, playback::*, shots::*, window_state::*};

pub const ICON: &[u8] = include_bytes!("../assets/icons/hicolor/256x256/apps/navify.png");

pub const ARTIST: usize = 0;
pub const ALBUM: usize = 1;
pub const SONG: usize = 2;
pub const PLAYLIST: usize = 3;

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
        let devices = devices.map(|v| Arc::new(v) as AnyData);
        Message::Loaded("devices".into(), 0, devices)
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

pub(crate) fn later(secs: f32, m: Message) -> Task<Message> {
    let wait = async move { tokio::time::sleep(Duration::from_secs_f32(secs)).await };
    Task::perform(wait, move |()| m)
}

fn stoppable(task: Task<Message>, timer: &mut Timer) -> Task<Message> {
    let (task, handle) = task.abortable();
    *timer = Some(handle.abort_on_drop());
    task
}

static SEED: LazyLock<std::hash::RandomState> = LazyLock::new(Default::default);

type Receiver = Mutex<Option<UnboundedReceiver<Message>>>;
static CH: LazyLock<(UnboundedSender<Message>, Receiver)> = LazyLock::new(|| {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    (tx, Mutex::new(Some(rx)))
});

#[derive(Clone)]
pub enum Message {
    Loaded(String, usize, Result<AnyData, String>),
    Nav(String),
    Back,
    Forward,
    Scrolled(f32, f32, f32),
    Search(String),
    Play(Vec<Song>, usize, String),
    PlayQueue(usize),
    Toggle,
    Prev,
    Next(bool),
    Seek(f32),
    Shuffle,
    Volume(f32),
    Step(bool, f32),
    Star(usize, Vec<Id>, bool),
    Rate(Id, u8),
    Queue(Vec<Song>, bool),
    RemoveFromQueue(usize),
    Menu(Box<MenuKind>),
    MenuBelow(Box<Message>, f32, f32),
    MenuClose,
    AddToPlaylist(Id, Vec<Id>),
    AddPage(String, Id),
    LibraryMenu(String),
    CreatePlaylist(String, Vec<Id>),
    DeletePlaylist(Id),
    RemoveFromPlaylist(Vec<(usize, Id)>),
    Radio(Id),
    Panel(u8),
    Drag(Option<u8>),
    SubmitLogin,
    LogOut,
    UseServer(String),
    DropServer(String),
    Do(Arc<Action>),
    ClearCache,
    Close,
    Noop,
    EditPlaylist(Id, String, String, bool),
    Modal(Id, u8),
    PlayPage(String, u8),
    Warm(String),
    RowMenu(String, usize),
    PlayAt(String, usize),
    Arrow(bool, Modifiers),
    Resize(f32, f32),
    ShowWindow,
    CloseWindow,
    Minimized(window::Id),
    Window(window::Id, window::Event),
    Key(String, bool),
    Confirm,
    Covers,
}

#[derive(Default)]
pub struct App {
    pub session: Option<Session>,
    pub cfg: Config,
    pub login: Login,
    renewal: Renewal,

    pub route: String,
    pub history: Vec<String>,
    pub history_at: usize,
    pub scrolls: HashMap<String, (f32, f32)>,
    pub at: Cell<f32>,
    warm: Warm,

    pub cache: Cache,
    pub seeds: HashMap<String, AnyData>,
    pub pending: HashSet<String>,
    stale: HashSet<String>,
    asked: HashMap<String, Option<String>>,
    pub covers: Covers,
    pub(crate) catalog: Option<Catalog>,
    catalog_at: Option<Instant>,
    home_wait: Option<bool>,

    pub player: Option<navify_audio::Player>,
    pub queue: Queue,
    pub index: usize,
    pub shuffle: Option<Vec<u32>>,
    pub repeat: u8,
    pub queue_name: String,
    pub queue_page: String,
    pub playing: bool,
    pub loaded: bool,
    pub position: f32,
    pub seek_preview: Option<f32>,
    pub volume: f32,
    pub muted: bool,
    pub sleep: Option<Option<Instant>>,
    pub recent: Vec<Song>,
    listening: Listening,
    saving: QueueSave,
    play_seq: u64,
    play_stop: Timer,

    media: Option<media::MediaControls>,
    os: OsMedia,
    tray: Option<Box<dyn Any>>,
    pub tray_host: bool,
    awake: bool,
    power: Option<std::sync::mpsc::Sender<bool>>,
    window: Window,
    pub hidden: bool,
    pub full: bool,

    pub starred: HashMap<Id, bool>,
    other_stars: [HashMap<Id, bool>; 2],
    pub ratings: HashMap<Id, u8>,
    pub plays: HashMap<Id, u32>,
    writes: usize,
    busy: HashMap<(usize, Id), ItemEdit>,
    dirty: HashMap<String, PlaylistEdit>,

    pub search_text: String,
    pub search_tab: usize,
    search_stop: [Timer; 3],
    pub quick_text: Option<String>,
    pub quick_row: usize,

    pub panel: u8,
    pub drag: Option<u8>,
    pub queue_drag: Option<(usize, usize)>,
    pub(crate) queue_y: f32,
    pub recent_tab: bool,
    pub lyric: bool,
    pub lib_filter: u8,
    pub library_search: Option<String>,
    pub lib_scroll: (f32, f32),
    pub(crate) sidebar: PageIndex<Sidebar, Vec<usize>>,

    pub menu: Option<Menu>,
    pub modal: Option<(Id, u8)>,
    pub held_message: Option<Message>,
    pub recording: Option<&'static str>,
    pub toast: Option<(u64, String)>,
    toast_seq: u64,
    last_warning: Option<String>,
    pub playlist_name: String,
    pub playlist_description: Option<text_editor::Content>,
    pub playlist_public: bool,

    pub selection: Option<(String, usize)>,
    pub picked: BTreeSet<usize>,
    anchor: usize,
    pub hover: Option<String>,
    pub playlist_search: Option<String>,
    pub song_finder: Option<String>,
    pub playlist_sort: u8,
    playlist_view: PlaylistView,
    headers: PageIndex<(), DiscHeaders>,
    pub popular_all: bool,
    pub disc_chip: u8,
    pub disc_old: bool,
    pub disc_name: bool,
    pub(crate) disc_order: PageIndex<(String, bool, bool), Vec<usize>>,
    pub(crate) shelf: PageIndex<(usize, u8), ([bool; 4], Vec<usize>)>,

    pub shot: Option<String>,
}

impl App {
    pub fn new() -> Self {
        let cfg = Config::load();
        let shot = std::env::var("NAVIFY_SHOT").ok().filter(|s| !s.is_empty());
        let mut servers = cfg.servers.iter();
        let active = servers.find(|s| cfg.active.as_ref() == Some(&s.id));
        let session = active.map(|s| Session::new(s.clone()));
        let cache = match &session {
            Some(s) if shot.is_none() => load_pages(&s.server.id),
            _ => Cache::new(),
        };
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
        let mut app = Self {
            stale: cache.keys().cloned().collect(),
            cache,
            session,
            player,
            shot,
            volume: cfg.settings.volume,
            cfg,
            ..Self::default()
        };
        app.route = app.first_route();
        app.history.push(app.route.clone());
        app
    }

    fn first_route(&self) -> String {
        let home = self.session.as_ref().map_or("login", |_| "home");
        shot_key(self.shot.as_deref()).unwrap_or_else(|| home.into())
    }

    pub fn boot() -> (Self, Task<Message>) {
        let mut app = Self::new();
        let env = |key| std::env::var(key).ok();
        let login_shot = app.shot.as_deref().is_some_and(|s| s.starts_with("login"));
        let minimize = app.cfg.settings.start_min;
        let open = app.shot.is_none().then(|| app.open(minimize));
        let start = if app.session.is_none()
            && !login_shot
            && let Some(url) = env("NAVIFY_URL")
            && let Some(user) = env("NAVIFY_USER")
            && let Some(pass) = env("NAVIFY_PASS")
        {
            app.login.busy = true;
            Some(login(url, user, pass))
        } else if app.session.is_some() || app.route != "login" {
            let route = std::mem::take(&mut app.route);
            app.history.clear();
            let extensions = app.shot.is_none().then(|| app.load_extensions());
            batch![app.open_session(route), extensions.flatten()]
        } else {
            app.show()
        };
        app.covers.wait = !app.stale.is_empty();
        let prune = app.disk(Some(300 << 20));
        let tasks = [Some(prune), open, start].into_iter().flatten();
        (app, Task::batch(tasks))
    }

    pub(crate) fn toast(&mut self, text: &str) -> Task<Message> {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast = Some((seq, text.to_string()));
        later(3.0, act(move |a| drop(a.toast.take_if(|t| t.0 == seq))))
    }

    fn warn(&mut self, error: String, text: &str) -> Effect {
        if self.last_warning.as_ref() == Some(&error) {
            return None;
        }
        self.last_warning = Some(error);
        Some(self.toast(text))
    }

    fn persist(&mut self) -> Task<Message> {
        static LAST: Mutex<u64> = Mutex::new(0);
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if let Some(s) = &self.session
            && let Some(saved) = self.cfg.servers.iter_mut().find(|v| v.id == s.server.id)
        {
            saved.jwt = s.jwt();
        }
        let cfg = self.cfg.clone();
        let n = NEXT.fetch_add(1, Relaxed);
        blocking("Could not save the settings. ", move || {
            let mut last = LAST.lock().expect("save lock");
            if n < *last {
                return Ok(());
            }
            *last = n;
            cfg.save()
        })
    }

    pub(crate) fn settings(&mut self, old: config::Settings) -> Task<Message> {
        self.menu = None;
        let new = &self.cfg.settings;
        macro_rules! changed {
            ($($field:ident),+) => { $(old.$field != new.$field)||+ };
        }
        let scrobble = changed!(scrobble, scrobble_by_time, scrobble_pct, scrobble_secs);
        let (grid, zoom) = (changed!(disc_grid), changed!(zoom));
        let gain = changed!(replaygain, preamp_db, fallback_db, rg_clip);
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
        let grid = grid.then(|| self.disc_load());
        let (width, height) = self.view_size();
        let zoom = zoom.then(|| self.update(Message::Resize(width, height)));
        let listen = (self.loaded && scrobble).then(|| self.listen(self.playing));
        let tasks = [grid, zoom, listen.flatten(), Some(self.persist())];
        Task::batch(tasks.into_iter().flatten())
    }

    fn open_panel(&mut self, panel: u8) -> Effect {
        self.queue_y = 0.0;
        self.panel = if self.panel == panel { 0 } else { panel };
        if self.panel != panel::ADD {
            self.song_finder = None;
        }
        let devices = (self.panel == panel::DEVICES).then(scan_devices);
        let find = (self.panel == panel::ADD).then(|| op::focus("pladd"));
        batch![self.about(), self.history(), devices, find]
    }

    pub(crate) fn history(&mut self) -> Effect {
        self.queue_drag = None;
        let native = self.session.as_ref().is_some_and(|s| s.server.native);
        let shown = native && self.panel == panel::QUEUE && self.recent_tab;
        self.request(shown.then_some("songs:recent")?, 0)
    }

    fn clear_cache(&mut self) -> Task<Message> {
        use std::io::ErrorKind::{DirectoryNotEmpty, NotFound};
        let wanted = std::mem::take(&mut self.covers.want);
        (self.covers, self.covers.want) = (Covers::default(), wanted);
        let remove = || loop {
            match std::fs::remove_dir_all(crate::api::cache_dir("")) {
                Err(e) if e.kind() == DirectoryNotEmpty => {}
                Err(e) if e.kind() != NotFound => return Err(e),
                _ => return Ok(()),
            }
        };
        blocking("Could not clear the cache. ", remove).chain(self.disk(None))
    }

    pub fn update(&mut self, m: Message) -> Task<Message> {
        let had_art = self.os.art.is_some();
        let task = self.handle(m);
        self.trim_cache();
        let warm = self.warm_track();
        self.update_playlist_view();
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
        match (task, warm, media) {
            (task, None, None) => task.unwrap_or_else(Task::none),
            (task, warm, media) => Task::batch([task, warm, media].into_iter().flatten()),
        }
    }

    fn confirm_first(&self, m: &Message) -> Option<(Id, u8)> {
        let st = &self.cfg.settings;
        let replaces = match m {
            Message::Play(..) => true,
            Message::PlayAt(key, row) => {
                let songs = self.songs_of(key).map(|(songs, _)| songs);
                let playable = |songs: Rows<Song>| songs.get(*row).is_some_and(|s| !s.is_dir);
                st.play_mode < 2 && *key != self.queue_page && songs.is_none_or(playable)
            }
            Message::PlayPage(key, 0) => st.play_mode < 2 && *key != self.queue_page,
            Message::PlayPage(key, 1) => *key != self.queue_page,
            Message::AddToPlaylist(id, ids) => {
                let (_, songs) = self.data::<PlaylistPage>(&format!("playlist:{id}"))?;
                let ids: HashSet<_> = ids.iter().collect();
                let duplicate = songs.iter().any(|s| ids.contains(&s.id));
                return duplicate.then(|| (id.clone(), modal::DUPLICATE));
            }
            _ => false,
        };
        let ask = replaces && st.confirm_queue && !self.queue.is_empty();
        ask.then(|| (Arc::from(""), modal::REPLACE_QUEUE))
    }

    fn handle(&mut self, m: Message) -> Effect {
        if self.modal.is_none()
            && let Some(modal) = self.confirm_first(&m)
        {
            (self.menu, self.modal, self.held_message) = (None, Some(modal), Some(m));
            return Some(focus_modal());
        }
        match m {
            Message::Do(f) => f(self),
            Message::Noop => None,
            Message::Covers if self.hidden || self.session.is_none() => None,
            Message::Covers => self.show_covers(),
            Message::Loaded(key, offset, result) => self.page_loaded(key, offset, result),
            Message::Confirm => {
                let held = self.held_message.take().map(|held| self.update(held));
                self.modal = None;
                held
            }

            Message::Nav(route) => self.nav(route),
            Message::Back | Message::Forward => {
                let step = if matches!(m, Message::Back) { -1 } else { 1 };
                let history_at = self.history_at.wrapping_add_signed(step);
                if history_at >= self.history.len()
                    || self.session.is_none()
                    || self.modal.is_some()
                {
                    return None;
                }
                self.history_at = history_at;
                self.show()
            }
            Message::Scrolled(offset, height, content) => self.scrolled(offset, height, content),
            Message::Search(text) => self.search(text),
            Message::Warm(route) => self.warm_page(route),
            Message::Panel(panel) => self.open_panel(panel),
            Message::Drag(divider) => {
                self.drag = divider;
                divider.is_none().then(|| self.persist())
            }

            Message::Play(songs, i, source) => {
                self.queue_page.clear();
                self.start(songs.into(), source, Some(i), self.shuffle.is_some())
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
                match self.index.checked_sub(1) {
                    Some(previous) if !track || self.pos() <= 3.0 => self.play_index(previous, 0.0),
                    _ => Some(self.update(Message::Seek(0.0))),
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
                None
            }
            Message::Step(true, steps) => {
                let volume = self.volume + steps * self.cfg.settings.vol_step / 100.0;
                Some(self.update(Message::Volume(volume.clamp(0.0, 1.0))))
            }
            Message::Step(false, steps) => {
                let position = self.pos() + steps * self.cfg.settings.seek_secs;
                Some(self.update(Message::Seek(position.max(0.0))))
            }
            Message::Queue(songs, next) => self.add_to_queue(songs, next),
            Message::RemoveFromQueue(i) => self.remove_from_queue(i),

            Message::Star(kind, ids, on) => self.set_starred(kind, ids, on),
            Message::Rate(id, rating) => self.set_rating(id, rating),
            Message::CreatePlaylist(name, ids) => self.create_playlist(name, ids),
            Message::DeletePlaylist(id) => self.delete_playlist(id),
            Message::AddToPlaylist(id, ids) => {
                if matches!(self.modal, Some((_, modal::DUPLICATE))) {
                    (self.modal, self.held_message) = (None, None);
                }
                self.change_rows(id, ids, Vec::new())
            }
            Message::RemoveFromPlaylist(rows) => self.remove_rows(rows),
            Message::AddPage(route, id) => self.add_page(route, id),
            Message::EditPlaylist(id, name, text, public) => {
                self.edit_details(id, name, text, public)
            }

            Message::Menu(kind) => self.open_menu(*kind),
            Message::MenuBelow(open, dx, dy) => self.open_menu_below(*open, dx, dy),
            Message::MenuClose => self.close_layer(),
            Message::LibraryMenu(route) => self.open_item_menu(&route),
            Message::RowMenu(key, row) => self.open_row_menu(key, row),
            Message::Modal(id, kind) => self.open_modal(id, kind),
            Message::Arrow(up, mods) => self.move_selection(up, mods),
            Message::Key(combo, repeat) => self.key_pressed(combo, repeat),

            Message::SubmitLogin => self.submit_login(),
            Message::LogOut => self.log_out(),
            Message::UseServer(id) => self.use_server(id),
            Message::DropServer(id) => batch![self.drop_server(id), self.persist()],
            Message::ClearCache => Some(self.clear_cache()),

            Message::Window(id, _) | Message::Minimized(id) if self.window.id != Some(id) => None,
            Message::Window(id, event) => self.window_event(id, event),
            Message::Resize(width, height) => self.resized(width, height),
            Message::Minimized(_) => self.minimized(),
            Message::ShowWindow => Some(self.show_window()),
            Message::CloseWindow => self.close_window(),
            Message::Close => self.quit(),
        }
    }

    pub fn view(&self) -> iced::Element<'_, Message> {
        self.covers.used.set(0);
        let body = crate::view::view(self);
        let mut frame = self.covers.frame.borrow_mut();
        frame.truncate(self.covers.used.get());
        let changed = *frame != self.covers.shown || (self.covers.wait && self.covers.disk == 0);
        let load = !self.hidden && self.session.is_some() && changed;
        let line = crate::pages::lyric_line(self);
        crate::view::smooth(body, self.cfg.settings.smooth, line, load)
    }

    pub fn title(&self) -> String {
        match self.current_song().filter(|_| self.playing) {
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
                | W::Resized(_)),
            ) => Some(Message::Window(id, event)),
            Event::Keyboard(KeyPressed {
                key,
                physical_key,
                modifiers,
                repeat,
                ..
            }) => {
                let latin = key.to_latin(physical_key);
                key_event(&key, latin, modifiers, repeat, status)
            }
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
                matches!(event, Event::Mouse(ButtonReleased(_))).then(|| task(App::q_drop))
            })
        });
        let lyrics = self.route == "lyrics" || self.panel == panel::PLAYING;
        let visible = self.playing && !self.hidden && lyrics;
        let wait = visible.then(|| crate::pages::lyric_wait(self)).flatten();
        let tick = wait.map(|ms| {
            let tick = iced::time::every(Duration::from_millis(ms));
            tick.map(|_| act(|a| a.position = a.pos()))
        });
        let dynamic = [divider, queue_row, tick].into_iter().flatten();
        Subscription::batch([input, messages].into_iter().chain(dynamic))
    }
}

#[cfg(test)]
mod tests;
