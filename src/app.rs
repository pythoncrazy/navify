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
use navify_audio::Track;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch};

use crate::api::{Album, Artist, Id, Info, Playlist, Session, Song, Trio, off};
use crate::config::{self, Config};
use crate::media;

#[macro_use]
mod cache;
mod catalog;
mod covers;
mod edits;
mod keys;
mod layout;
mod playback;
mod queue;

use edits::*;
pub use {cache::*, catalog::*, covers::*, keys::*, queue::*};

pub const ICON: &[u8] = include_bytes!("../assets/icons/hicolor/256x256/apps/navify.png");

type Sidebar = (u8, u8, String, Vec<String>);

type Run = dyn Fn(&mut App) -> Task<Message> + Send + Sync;

#[derive(Clone, Debug)]
pub enum MenuKind {
    Song(Vec<Song>, Option<(&'static str, Message)>),
    Album(Box<Album>),
    Artist(Artist),
    Playlist(Playlist),
    User,
    Create,
    View,
    Columns,
    Disc,
    LibSort,
}

#[derive(Clone, Debug)]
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

#[derive(Clone)]
pub struct Act(Arc<Run>);

impl std::fmt::Debug for Act {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Act")
    }
}

pub fn task(f: impl Fn(&mut App) -> Task<Message> + Send + Sync + 'static) -> Message {
    Message::Do(Act(Arc::new(f)))
}

pub fn act(f: impl Fn(&mut App) + Send + Sync + 'static) -> Message {
    task(move |a| {
        f(a);
        Task::none()
    })
}

pub fn set<T: Clone + Send + Sync + 'static>(f: fn(&mut config::Settings, T), v: T) -> Message {
    task(move |a| {
        let o = a.cfg.settings.clone();
        f(&mut a.cfg.settings, v.clone());
        a.settings(o)
    })
}

fn scan_devices() -> Task<Message> {
    Task::perform(off(navify_audio::devices), |d| {
        let d = d.map(|v| Arc::new(v) as AnyData);
        Message::Loaded("devices".into(), 0, d)
    })
}

fn reply(s: Session, f: impl FnOnce(&mut App) -> Task<Message> + Send + 'static) -> Message {
    let pending = Mutex::new(Some(f));
    task(move |a| {
        let f = pending.lock().expect("server reply").take();
        match f {
            Some(f) if a.session.as_ref().is_some_and(|cur| cur.same(&s)) => f(a),
            _ => Task::none(),
        }
    })
}

fn is_expired(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
}

fn say(text: String) -> Message {
    task(move |a| a.toast(&text))
}

fn blocking<E: std::fmt::Display + Send + 'static>(
    fail: &'static str,
    f: impl FnOnce() -> Result<(), E> + Send + 'static,
) -> Task<Message> {
    Task::perform(off(f), move |r| match r {
        Ok(()) => Message::Noop,
        Err(e) => say(format!("{fail}{e:#}")),
    })
}

static SEED: LazyLock<std::hash::RandomState> = LazyLock::new(Default::default);

pub(crate) fn later(secs: f32, m: Message) -> Task<Message> {
    Task::perform(
        async move { tokio::time::sleep(Duration::from_secs_f32(secs)).await },
        move |()| m,
    )
}

#[derive(Clone, Debug)]
pub enum Message {
    Loaded(String, usize, Result<AnyData, String>),
    Nav(String),
    Back,
    Fwd,
    Scrolled(f32, f32, f32),
    Search(String),
    Play(Vec<Song>, usize, String),
    PlayQueue(usize),
    Toggle,
    Prev,
    Next(bool),
    Seek(f32),
    Shuffle,
    Vol(f32),
    Step(bool, f32),
    Star(usize, Vec<Id>, bool),
    Rate(Id, u8),
    Queue(Vec<Song>, bool),
    QDel(usize),
    Menu(Box<MenuKind>),
    MenuBelow(Box<Message>, f32, f32),
    MenuClose,
    PlAdd(Id, Vec<Id>),
    AddCtx(String, Id),
    LibMenu(String),
    PlNew(String, Vec<Id>),
    PlDel(Id),
    PlRemove(Vec<(usize, Id)>),
    Radio(Id),
    Panel(u8),
    Drag(Option<u8>),
    LSubmit,
    LogOut,
    UseServer(String),
    DropServer(String),
    Do(Act),
    ClearCache,
    Close,
    Noop,
    Edit(Id, String, String, bool),
    Modal(Id, u8),
    PlayCtx(String, u8),
    Warm(String),
    RowMenu(String, usize),
    SelectAll,
    DeleteSel,
    PlayAt(String, usize),
    Arrow(bool),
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
pub struct Login {
    pub url: String,
    pub user: String,
    pub pass: String,
    pub remember: bool,
    pub busy: bool,
    pub error: String,
}

type Os = (String, bool, Option<String>, Option<(f64, [bool; 3])>, bool);

#[derive(Default)]
pub struct App {
    pub session: Option<Session>,
    pub cfg: Config,
    pub route: String,
    pub history: Vec<String>,
    pub hi: usize,
    pub cache: Cache,
    pub seeds: HashMap<String, AnyData>,
    stale: HashSet<String>,
    dirty: HashMap<String, (EditResult, bool, Undo)>,
    pub pending: HashSet<String>,
    pub scrolls: HashMap<String, (f32, f32)>,
    pub at: Cell<f32>,
    pub lyric: bool,
    pub covers: Covers,
    pub player: Option<navify_audio::Player>,
    media: Option<media::MediaControls>,
    tray: Option<Box<dyn Any>>,
    pub tray_host: bool,
    win: Option<window::Id>,
    maximized: bool,
    full_size: Option<(f32, f32)>,
    os: Os,
    pub queue: Queue,
    pub index: usize,
    pub shuffle: Option<Vec<u32>>,
    pub repeat: u8,
    pub source: String,
    pub ctx: String,
    pub playing: bool,
    pub position: f32,
    scrobbled: bool,
    heard: f32,
    since: Option<Instant>,
    listen_seq: u64,
    pub loaded: bool,
    pub starred: HashMap<Id, bool>,
    other_stars: [HashMap<Id, bool>; 2],
    writes: usize,
    busy: Busy,
    pub ratings: HashMap<Id, u8>,
    pub plays: HashMap<Id, u32>,
    pub search_q: String,
    search_stop: [Option<iced::task::Handle>; 3],
    pub quick: Option<String>,
    pub quick_at: usize,
    pub menu: Option<Menu>,
    pub toast: Option<(u64, String)>,
    pub toast_seq: u64,
    pub save_seq: u64,
    pub sleep: Option<Option<Instant>>,
    save_stop: Option<iced::task::Handle>,
    save_dirty: bool,
    save_locks: HashMap<String, Arc<tokio::sync::Mutex<u64>>>,
    play_seq: u64,
    play_stop: Option<iced::task::Handle>,
    pub panel: u8,
    pub lib_filter: u8,
    pub lib_find: Option<String>,
    pub lib_scroll: (f32, f32),
    pub(crate) sidebar: PageIndex<Sidebar, Vec<usize>>,
    pub(crate) disc_order: PageIndex<(String, bool, bool), Vec<usize>>,
    pub(crate) shelf: PageIndex<(usize, u8), ([bool; 4], Vec<usize>)>,
    headers: PageIndex<(), DiscHeaders>,
    pub drag: Option<u8>,
    pub volume: f32,
    pub muted: bool,
    pub login: Login,
    pub hidden: bool,
    pub modal: Option<(Id, u8)>,
    pub held: Option<Message>,
    expired: (Vec<String>, Option<Instant>),
    pub recording: Option<&'static str>,
    awake: (bool, Option<std::sync::mpsc::Sender<bool>>),
    pub new_pl_desc: Option<text_editor::Content>,
    pub shot: Option<String>,
    pub new_pl: String,
    pub new_pl_public: bool,
    pub sel: Option<(String, usize)>,
    pub picked: BTreeSet<usize>,
    anchor: usize,
    pub hover: Option<String>,
    aim: Option<String>,
    pub(crate) catalog: Option<Catalog>,
    catalog_at: Option<Instant>,
    home_wait: Option<bool>,
    asked: HashMap<String, Option<String>>,
    told: Option<String>,
    heard_stop: Option<iced::task::Handle>,
    warmed: Option<String>,
    warm_at: u64,
    warm_stop: Option<iced::task::Handle>,
    pub popular_all: bool,
    pub search_tab: usize,
    pub disc_chip: u8,
    pub disc_old: bool,
    pub disc_name: bool,
    pub seek_preview: Option<f32>,
    pub recent: Vec<Song>,
    pub recent_tab: bool,
    pub(crate) queue_y: f32,
    pub qmove: Option<(usize, usize)>,
    pub full: bool,
    pub pl_find: Option<String>,
    pub pl_more: Option<String>,
    pub pl_sort: u8,
    pl_view: PlView,
}

fn shot_key(shot: Option<&str>) -> Option<String> {
    let k = shot?.split('|').next()?;
    (!k.is_empty() && k != "login" && k != "*").then(|| k.to_string())
}

fn login(u: String, n: String, p: String) -> Task<Message> {
    let run = async move { Session::login(&u, &n, &p).await };
    Task::perform(run, |r| {
        let r = r.map_err(|e| e.to_string());
        task(move |a| a.logged_in(r.clone()))
    })
}

impl App {
    pub fn new() -> Self {
        let cfg = Config::load();
        let shot = std::env::var("NAVIFY_SHOT").ok().filter(|s| !s.is_empty());
        let want = cfg.active.as_ref();
        let active = cfg.servers.iter().find(|s| want == Some(&s.id));
        let session = active.map(|s| Session::new(s.clone()));
        let route = if session.is_some() { "home" } else { "login" };
        let route = shot_key(shot.as_deref()).unwrap_or(route.into());
        let player = tokio::runtime::Handle::try_current().ok().map(|h| {
            let (p, mut rx) = navify_audio::Player::new(h.clone(), Session::client());
            p.set_device(&cfg.settings.device);
            h.spawn(async move {
                while let Some((n, e)) = rx.recv().await {
                    let _ = CH.0.send(task(move |a| a.audio(n, e.clone())));
                }
            });
            p
        });
        let history = vec![if route == "login" { "login" } else { "home" }.into()];
        let volume = cfg.settings.volume;
        let cache = session
            .as_ref()
            .filter(|_| shot.is_none())
            .map_or_else(HashMap::new, |s| load_data(&s.server.id));
        Self {
            stale: cache.keys().cloned().collect(),
            cache,
            session,
            cfg,
            route,
            history,
            player,
            shot,
            volume,
            ..Self::default()
        }
    }

    pub fn boot() -> (Self, Task<Message>) {
        let mut app = Self::new();
        let env = |k| std::env::var(k).ok();
        let creds = env("NAVIFY_URL").zip(env("NAVIFY_USER"));
        let creds = creds.zip(env("NAVIFY_PASS"));
        let min = app.cfg.settings.start_min;
        let open = Task::batch(app.shot.is_none().then(|| app.open(min)));
        let start = if app.session.is_none()
            && !app.shot.as_deref().is_some_and(|s| s.starts_with("login"))
            && let Some(((u, n), p)) = creds
        {
            app.login.busy = true;
            login(u, n, p)
        } else if app.session.is_some() || app.route != "login" {
            let r = std::mem::take(&mut app.route);
            app.history.clear();
            let set = |a: &mut App, r: anyhow::Result<Vec<String>>| {
                let cur = a.session.as_mut().expect("a session");
                let Some(ext) = r.ok().filter(|ext| cur.server.ext != *ext) else {
                    return Task::none();
                };
                cur.server.ext = ext.clone();
                let id = cur.server.id.clone();
                let saved = a.cfg.servers.iter_mut().filter(|v| v.id == id);
                saved.for_each(|v| v.ext = ext.clone());
                a.cache.retain(|k, _| !k.starts_with("lyrics:"));
                Task::batch([a.persist(), a.about()])
            };
            let load = |s: Session| async move { s.extensions().await };
            let ext = app.shot.is_none().then(|| app.ask(load, set));
            let sync = app.sync_index();
            Task::batch([app.nav(r), app.restore(), sync].into_iter().chain(ext))
        } else {
            app.show()
        };
        app.covers.wait = !app.stale.is_empty();
        let prune = app.disk(Some(300 << 20));
        (app, Task::batch([prune, open, start]))
    }

    fn apply_shot_setup(&mut self) -> Task<Message> {
        let lists = self.cache.values().filter_map(|(_, v)| song_list(v));
        let songs: Vec<_> = match self.songs_of(&self.route) {
            Some((rows, _)) => rows.iter().take(20).cloned().collect(),
            None => lists
                .map(|l| l.0)
                .find(|s| !s.is_empty())
                .unwrap_or_default()
                .iter()
                .take(20)
                .cloned()
                .collect(),
        };
        let setups = self.shot.take().unwrap_or_default();
        let mut task = Task::none();
        for s in setups.split_once('|').map_or("", |x| x.1).split(',') {
            match s {
                "queue" | "panel1" => {
                    (self.queue, self.index) = (songs.clone().into(), 0);
                    let album = songs.first().filter(|_| self.route.starts_with("album:"));
                    self.source =
                        album.map_or_else(|| "Liked Songs".into(), |s| s.album.to_string());
                    self.panel = if s == "queue" { 2 } else { 1 };
                    let first = songs.first().map(|s| format!("lyrics:{}", s.id));
                    task = Task::batch(first.map(|k| self.request(&k, 0)));
                    let recent = self.data::<Home>("home").and_then(|h| h[0].first());
                    if let Some(a) = recent.filter(|_| songs.is_empty()) {
                        task = self.update(Message::PlayCtx(format!("album:{}", a.id), 0));
                    }
                }
                "menu" if !songs.is_empty() => {
                    CURSOR.store(bits(480.0, 300.0), Relaxed);
                    let kind = Box::new(MenuKind::Song(songs[..1].to_vec(), None));
                    task = self.update(Message::Menu(kind));
                }
                "collapsed" => self.cfg.settings.lib_collapsed = true,
                "toast" => self.toast = Some((u64::MAX, "Added to queue".into())),
                "modal1" | "modal2" => {
                    let lib = self.data::<Lib>("lib").expect("the library is loaded");
                    let id = lib.playlists[0].id.clone();
                    task = self.update(Message::Modal(id, s.as_bytes()[5] - b'0'));
                }
                "lyrics" if !songs.is_empty() => {
                    (self.queue, self.index) = (songs[..1].to_vec().into(), 0);
                    task = self.nav("lyrics".into());
                }
                _ => {}
            }
        }
        task
    }

    fn open(&mut self, minimize: bool) -> Task<Message> {
        use iced::Size;
        use window::raw_window_handle::RawWindowHandle;
        let png = ::image::load_from_memory(ICON).expect("the bundled icon is a PNG");
        let icon = png.into_rgba8();
        let (iw, ih) = icon.dimensions();
        let icon = window::icon::from_rgba(icon.into_raw(), iw, ih);
        let (w, h) = self.cfg.settings.window;
        let st = &self.cfg.settings;
        let settings = window::Settings {
            size: Size::new(w.max(800.0), h.max(600.0)) * (1.0 / self.scale()),
            min_size: Some(Size::new(800.0, 600.0)),
            exit_on_close_request: false,
            visible: !(minimize && (st.tray || st.min_tray)),
            icon: Some(icon.expect("the bundled icon has a valid size")),
            #[cfg(target_os = "linux")]
            platform_specific: window::settings::PlatformSpecific {
                application_id: "navify".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let (id, open) = window::open(settings);
        self.win = Some(id);
        let at = [self.at.get(), self.lib_scroll.0, self.queue_y];
        let handle = |id| {
            window::run(id, |w| match w.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
                _ => 0,
            })
        };
        open.then(handle)
            .map(move |hwnd| task(move |a| a.opened(id, hwnd, minimize, at)))
    }

    fn save(&mut self) -> Task<Message> {
        let q = self.save_queue();
        Task::batch([q, self.persist(), self.save_data()])
    }

    fn hide(&mut self) -> Task<Message> {
        let Some(id) = self.win else {
            return Task::none();
        };
        (self.hidden, self.full, self.full_size) = (true, false, None);
        (self.recording, self.hover) = (None, None);
        let hide = if cfg!(windows) {
            window::set_mode(id, window::Mode::Hidden)
        } else {
            self.win = None;
            window::is_maximized(id)
                .then(move |on| Task::done(act(move |a| a.maximized = on)).chain(window::close(id)))
        };
        Task::batch([hide, self.save()])
    }

    pub(crate) fn toast(&mut self, text: &str) -> Task<Message> {
        self.toast_seq += 1;
        let n = self.toast_seq;
        self.toast = Some((n, text.to_string()));
        let clear = act(move |a| a.toast = a.toast.take().filter(|t| t.0 != n));
        later(3.0, clear)
    }

    fn warn(&mut self, e: String, text: &str) -> Task<Message> {
        match self.told.replace(e.clone()) == Some(e) {
            true => Task::none(),
            false => self.toast(text),
        }
    }

    fn persist(&mut self) -> Task<Message> {
        if let Some(s) = &self.session
            && let Some(v) = self.cfg.servers.iter_mut().find(|v| v.id == s.server.id)
        {
            v.jwt = s.jwt();
        }
        let c = self.cfg.clone();
        static LAST: Mutex<u64> = Mutex::new(0);
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let n = NEXT.fetch_add(1, Relaxed);
        let save = move || {
            let mut last = LAST.lock().expect("save lock");
            if n < *last {
                return Ok(());
            }
            *last = n;
            c.save()
        };
        blocking("Could not save the settings. ", save)
    }

    pub fn binding(&self, id: &str) -> &str {
        let default = KEYS.iter().find(|k| k.0 == id).expect("a known action").2;
        let keys = &self.cfg.settings.keys;
        keys.get(id).map_or(default, |s| s.as_str())
    }

    pub fn lib_top(&mut self) -> Task<Message> {
        self.lib_scroll.0 = 0.0;
        op::scroll_to("library", AbsoluteOffset { x: 0.0, y: 0.0 })
    }

    pub fn lib_collapse(&mut self) {
        self.cfg.settings.lib_collapsed = !self.cfg.settings.lib_collapsed;
    }

    pub fn set_full(&mut self, on: bool) -> Task<Message> {
        use window::{Mode, set_mode};
        self.full = on;
        self.full_size = self.full_size.filter(|_| on);
        let mode = if on { Mode::Fullscreen } else { Mode::Windowed };
        let mode = self.win.map(|id| set_mode(id, mode));
        Task::batch(mode)
    }

    fn ask<T, F>(
        &self,
        f: impl FnOnce(Session) -> F,
        done: impl FnOnce(&mut App, T) -> Task<Message> + Send + 'static,
    ) -> Task<Message>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let Some(s) = self.session.clone() else {
            return Task::none();
        };
        Task::perform(f(s.clone()), move |r| reply(s, move |a| done(a, r)))
    }

    fn call<T, F>(
        &self,
        f: impl FnOnce(Session) -> F,
        fail: &'static str,
        ok: impl FnOnce(&mut App, T) -> Task<Message> + Send + 'static,
    ) -> Task<Message>
    where
        F: Future<Output = anyhow::Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        self.ask(f, move |a, r| match r {
            Ok(value) => ok(a, value),
            Err(e) => {
                let t = a.toast(&format!("{fail} {e}"));
                match is_expired(&e) {
                    true => Task::batch([t, a.expired(a.key_of(&a.route))]),
                    false => t,
                }
            }
        })
    }

    pub(crate) fn type_search(&mut self, text: String, i: usize, submit: bool) -> Task<Message> {
        fn input(a: &mut App, i: usize) -> &mut String {
            match i {
                0 => &mut a.search_q,
                1 => a.pl_more.get_or_insert_default(),
                _ => a.quick.get_or_insert_default(),
            }
        }
        self.search_stop[i] = None;
        input(self, i).clone_from(&text);
        self.quick_at = 0;
        let q = text.trim();
        if i > 0 && q.is_empty() {
            return Task::none();
        }
        let key = format!("search:{q}");
        let immediate =
            submit || q.is_empty() || self.catalog.is_some() || self.data::<Trio>(&key).is_some();
        let run = move |a: &mut App| {
            let open = [true, a.pl_more.is_some(), a.quick.is_some()][i];
            if !open || *input(a, i) != text {
                return Task::none();
            }
            a.search_stop[i] = None;
            if i > 0 {
                a.request(&key, 0)
            } else {
                a.handle(Message::Search(text))
            }
        };
        let Some(session) = self.session.as_ref().filter(|_| !immediate) else {
            return run(self);
        };
        let (delay, stop) = later(0.12, reply(session.clone(), run)).abortable();
        self.search_stop[i] = Some(stop.abort_on_drop());
        delay
    }

    fn nav(&mut self, route: String) -> Task<Message> {
        if route == self.route && !route.starts_with("search") {
            return Task::none();
        }
        self.history.truncate(self.hi + 1);
        self.history.push(route);
        self.hi = self.history.len() - 1;
        self.show()
    }

    fn show(&mut self) -> Task<Message> {
        self.search_stop = Default::default();
        self.recording = None;
        let route = self.history[self.hi].clone();
        self.aim = self.aim.take().filter(|r| *r == route);
        if self.warm_stop.is_some() && self.warmed.as_ref() != Some(&route) {
            self.warm_stop = None;
            self.warmed = None;
        }
        let (off, view) = self.scroll();
        if off != self.at.get() {
            self.scrolls
                .insert(self.route.clone(), (self.at.get(), view));
        }
        (self.route, self.pl_find, self.pl_more) = (route.clone(), None, None);
        self.covers.wait = false;
        if !self.covers.failed.is_empty() {
            self.covers.failed.clear();
            self.covers.shown.clear();
        }
        self.panel = [self.panel, 0][usize::from(self.panel == 4)];
        (self.menu, self.sel, self.picked) = (None, None, BTreeSet::new());
        let keep = |h: &String| h.starts_with("lib") || h == "queue" || h == "search";
        self.hover = self.hover.take().filter(keep);
        (self.popular_all, self.disc_chip) = (false, 0);
        if !route.starts_with("discography:") {
            self.disc_order.take();
        }
        self.headers.take();
        if !route.starts_with("search") {
            self.search_tab = 0;
        }
        let q = route.strip_prefix("search:").unwrap_or("");
        if self.search_q.trim() != q {
            self.search_q = q.into();
        }
        let key = self.key_of(&route);
        self.seeds.clear();
        let mut tasks: Vec<_> = self
            .page_keys()
            .iter()
            .map(|k| self.request(k, 0))
            .collect();
        self.seeds.extend(self.seed(&key).map(|v| (key.clone(), v)));
        if self.full {
            tasks.push(self.set_full(false));
        }
        tasks.push(self.disc_load());
        match route == "lyrics" {
            true => self.lyric = true,
            false => tasks.push(self.scroll_to(self.scrolls.get(&route).map_or(0.0, |s| s.0))),
        }
        if route == "settings" {
            tasks.extend([scan_devices(), self.disk(None)]);
        }
        Task::batch(tasks)
    }

    pub(crate) fn settings(&mut self, o: config::Settings) -> Task<Message> {
        self.menu = None;
        let n = &self.cfg.settings;
        if let Some(p) = &self.player
            && o.device != n.device
        {
            p.set_device(&n.device);
        }
        macro_rules! diff {
            ($($f:ident),+) => { $(o.$f != n.$f)||+ };
        }
        let heard = self.loaded && diff!(scrobble, scrobble_by_time, scrobble_pct, scrobble_secs);
        let (grid, zoom) = (diff!(disc_grid), diff!(zoom));
        let gain = diff!(replaygain, preamp_db, fallback_db, rg_clip);
        if (gain || diff!(transcode_format, transcode_max_bitrate))
            && let (Some(p), Some(s)) = (&self.player, self.current_song())
        {
            p.set_gain(self.gain(s));
            self.queue_next_refresh();
        }
        let (w, h) = self.view_size();
        let grid = Task::batch(grid.then(|| self.disc_load()));
        let zoom = Task::batch(zoom.then(|| self.update(Message::Resize(w, h))));
        let heard = Task::batch(heard.then(|| self.listen(self.playing)));
        if o.queue_sync && !self.cfg.settings.queue_sync {
            self.save_seq += 1;
            self.save_stop = None;
            self.save_dirty = false;
        }
        Task::batch([grid, zoom, heard, self.persist()])
    }

    fn reset(&mut self) -> Task<Message> {
        let save = self.save_queue();
        let h = self.halt();
        let win = self.win.filter(|_| self.full);
        let unfull = Task::batch(win.map(|id| window::set_mode(id, window::Mode::Windowed)));
        (self.queue, self.shuffle, self.index, self.position) = (Default::default(), None, 0, 0.0);
        (self.ctx, self.source, self.qmove, self.catalog) = Default::default();
        (self.starred, self.ratings, self.plays, self.recent) = Default::default();
        self.other_stars = Default::default();
        (self.cache, self.seeds, self.pending, self.scrolls) = Default::default();
        (self.covers, self.history, self.hi, self.panel) = Default::default();
        (self.menu, self.modal, self.recording, self.hover) = Default::default();
        (self.sel, self.picked, self.pl_find, self.pl_more) = Default::default();
        (self.lib_find, self.full, self.stale, self.dirty) = Default::default();
        self.quick = None;
        (self.asked, self.catalog_at, self.home_wait) = Default::default();
        self.sidebar.take();
        self.disc_order.take();
        self.shelf.take();
        self.headers.take();
        (self.aim, self.warmed, self.warm_stop) = Default::default();
        (self.writes, self.busy) = Default::default();
        (self.search_q, self.search_stop) = Default::default();
        (self.route, self.expired, self.sleep) = Default::default();
        self.queue_y = 0.0;
        self.full_size = None;
        self.save_seq += 1;
        (self.save_stop, self.save_dirty) = Default::default();
        self.replace_play();
        Task::batch([save, h, unfull])
    }

    pub fn update(&mut self, m: Message) -> Task<Message> {
        use media::MediaPlayback as P;
        let had_art = self.os.2.is_some();
        let mut t = self.handle(m);
        if self.cache.len() > KEEP {
            let mut keep = self.page_keys();
            keep.extend(crate::pages::disc_keys(self));
            keep.extend(self.lead_artist().map(|id| format!("info:{id}")));
            keep.extend(self.current_song().map(|s| format!("lyrics:{}", s.id)));
            let finds = self.pl_more.iter().chain(&self.quick);
            keep.extend(finds.map(|q| format!("search:{}", q.trim())));
            while self.cache.len() > KEEP {
                let entries = self.cache.iter().filter(|(k, _)| {
                    !matches!(k.as_str(), "lists" | "devices" | "disk" | "songs:recent")
                        && !keep.contains(*k)
                        && !self.dirty.contains_key(*k)
                });
                let Some((k, _)) =
                    entries.min_by_key(|&(k, (t, _))| (!self.stale.contains(k), *t, k.as_str()))
                else {
                    break;
                };
                let k = k.clone();
                self.cache.remove(&k);
                self.stale.remove(&k);
            }
        }
        if let Some(w) = self.warm() {
            t = Task::batch([t, w]);
        }
        let data = self.cache.get(&self.route);
        let data = data.map_or(0, |c| Arc::as_ptr(&c.1).cast::<()>() as usize);
        let (r, f, s, d, _) = &self.pl_view;
        if (r, f, *s, *d) != (&self.route, &self.pl_find, self.pl_sort, data) {
            let diff = (f, *s) != (&self.pl_find, self.pl_sort);
            let (same, pl) = (*r == self.route, self.route.starts_with("playlist:"));
            if same && (diff || pl) && self.sel.as_ref().is_some_and(|s| s.0 == self.route) {
                (self.sel, self.picked) = (None, BTreeSet::new());
            }
            let rows = self.pl_view_of().filter(|_| pl).map(Arc::new);
            let (r, f) = (self.route.clone(), self.pl_find.clone());
            self.pl_view = (r, f, self.pl_sort, data, rows);
        }
        let awake = self.playing && self.cfg.settings.awake;
        if awake != self.awake.0 {
            let tx = self
                .awake
                .1
                .get_or_insert_with(|| crate::power::spawn(CH.0.clone()));
            tx.send(awake).expect("the power thread runs");
            self.awake.0 = awake;
        }
        if let Some(p) = &self.player {
            p.set_volume(if self.muted { 0.0 } else { self.volume });
            p.set_crossfade(self.cfg.settings.crossfade_secs);
        }
        let moved = std::mem::take(&mut self.os.4);
        let song = self.current_song();
        let id = song.map_or("", |s| s.id.as_ref());
        let track = id != self.os.0;
        let playback = track || self.playing != self.os.1 || moved;
        let changed = had_art != self.os.2.is_some();
        let volume = f64::from(if self.muted { 0.0 } else { self.volume });
        let seekable = song.is_some_and(|s| s.url.is_empty() && s.duration > 0.0);
        let can = [song.is_some(), seekable, self.next_index(true).is_some()];
        let controls = Some((volume, can)).filter(|c| self.os.3.as_ref() != Some(c));
        let controls = controls.filter(|_| cfg!(target_os = "linux"));
        if self.media.is_none() || !playback && !changed && controls.is_none() {
            return t;
        }
        if track {
            t = Task::batch([t, self.media_art()]);
        }
        let metadata = !cfg!(target_os = "linux") || track || changed;
        let progress = Some(media::MediaPosition(Duration::from_secs_f32(
            self.pos().max(0.0),
        )));
        let state = match (song, self.playing) {
            (None, _) => P::Stopped,
            (_, true) => P::Playing { progress },
            _ => P::Paused { progress },
        };
        let song = song.filter(|_| metadata).cloned();
        if track {
            self.os.0 = id.to_string();
            self.os.2 = None;
        }
        self.os.1 = self.playing;
        self.os.3 = controls.or(self.os.3);
        #[cfg(target_os = "linux")]
        let clock = self.clock(None);
        let media = self.media.as_mut().expect("active media controls");
        let art = self.os.2.as_deref();
        let send = || {
            #[cfg(target_os = "linux")]
            if let Some((volume, can)) = controls {
                media.set_controls(volume, can)?;
            }
            if metadata {
                let song = song.as_ref();
                media.set_metadata(media::MediaMetadata {
                    #[cfg(target_os = "linux")]
                    id: song.map(|s| &*s.id),
                    title: song.map(|s| s.title.as_ref()),
                    album: song.map(|s| &*s.album),
                    artist: song.map(|s| &*s.artist),
                    cover_url: art,
                    duration: song
                        .filter(|s| s.duration > 0.0)
                        .map(|s| Duration::from_secs_f32(s.duration)),
                })?;
            }
            if playback || !cfg!(target_os = "linux") {
                #[cfg(target_os = "linux")]
                media.set_clock(clock, moved)?;
                media.set_playback(state)?;
            }
            Ok::<_, media::Error>(())
        };
        if let Err(e) = send() {
            if cfg!(target_os = "linux") {
                self.media = None;
            }
            return Task::batch([
                t,
                self.toast(&format!("Could not update the media controls. {e:?}")),
            ]);
        }
        t
    }

    fn handle(&mut self, m: Message) -> Task<Message> {
        use window::Event as W;
        let st = &self.cfg.settings;
        let q = (st.confirm_queue && !self.queue.is_empty()).then(|| (Arc::from(""), 4));
        let hold = match &m {
            Message::Play(..) => q,
            Message::PlayAt(k, n) => {
                let ok = self.songs_of(k);
                let ok = ok.is_none_or(|(l, _)| l.get(*n).is_some_and(|s| !s.is_dir));
                q.filter(|_| ok && st.play_mode < 2 && *k != self.ctx)
            }
            Message::PlayCtx(k, 0) => q.filter(|_| st.play_mode < 2 && *k != self.ctx),
            Message::PlayCtx(k, 1) => q.filter(|_| *k != self.ctx),
            Message::PlAdd(pid, ids) => {
                let have = self.data::<(Playlist, Vec<Song>)>(&format!("playlist:{pid}"));
                let dup = have.is_some_and(|p| {
                    let ids: HashSet<_> = ids.iter().collect();
                    p.1.iter().any(|s| ids.contains(&s.id))
                });
                dup.then(|| (pid.clone(), 7))
            }
            _ => None,
        };
        if let Some(h) = hold.filter(|_| self.modal.is_none()) {
            (self.menu, self.modal, self.held) = (None, Some(h), Some(m));
            return layer_focus(true, |_, n| n.min(2) - 1);
        }
        if let Message::Loaded(key, off, result) = &m {
            self.pending.remove(&format!("{key}#{off}"));
            if self.data::<Vec<u32>>(key).is_some() {
                return Task::none();
            }
            if let Some(q) = key.strip_prefix("search:") {
                let mut finds = self.pl_more.iter().chain(&self.quick);
                let live = self.route == *key || finds.any(|t| t.trim() == q);
                if self.catalog.is_some() || !live && result.is_err() {
                    return Task::none();
                }
            }
        }
        match m {
            Message::Covers if !self.hidden && self.session.is_some() => {
                let c = &mut self.covers;
                let mut ids = std::mem::take(&mut c.shown);
                std::mem::swap(&mut ids, c.frame.get_mut());
                {
                    let mut visible = c.visible.lock().expect("cover set");
                    visible.clear();
                    for (id, _) in &ids {
                        let key = visible
                            .entry(bare(id).to_owned())
                            .or_insert_with(|| id.clone());
                        if !key.contains('#') && id.contains('#') {
                            key.clone_from(id);
                        }
                    }
                }
                let load = self.want_covers(&ids);
                self.covers.shown = ids;
                self.covers.wait &= self.covers.disk > 0;
                return load;
            }
            Message::Covers => {}
            Message::Confirm => {
                let t = self.held.take().map_or_else(Task::none, |m| self.update(m));
                self.modal = None;
                return t;
            }
            Message::Loaded(key, 0, _) if self.asked.get(&key) == Some(&None) => {
                self.asked.remove(&key);
                if self.dirty.contains_key(&key) {
                    return Task::none();
                }
                self.stale.insert(key.clone());
                return self.request(&key, 0);
            }
            Message::Loaded(key, _, Err(e)) => {
                if self.shot.is_some() {
                    eprintln!("LOAD-ERR {key} {e}");
                }
                let seed = self.seeds.remove(&key).filter(|_| self.catalog.is_some());
                if let Some(v) = seed.filter(|_| !key.starts_with("playlist:")) {
                    self.cache.insert(key.clone(), (Instant::now(), v));
                    self.stale.insert(key.clone());
                }
                self.asked.remove(&key);
                if self.cache.contains_key(&key) || key != self.key_of(&self.route) {
                    return self.warn(e.clone(), &e);
                }
                self.cache.insert(key, (Instant::now(), Arc::new(e)));
            }
            Message::Loaded(key, off, Ok(v)) => {
                self.told = None;
                self.stale.remove(&key);
                if let Some((p, songs)) = v.downcast_ref::<(Playlist, Vec<Song>)>()
                    && let Some(changed) = self.asked.remove(&key).flatten()
                {
                    self.cache
                        .entry("lists".into())
                        .or_insert_with(|| (Instant::now(), Arc::new(Lists::new())));
                    self.edit::<Lists>("lists", |l| {
                        l.insert(
                            p.id.clone(),
                            (changed, songs.iter().map(|s| s.id.clone()).collect()),
                        );
                    });
                }
                let mb = key
                    .strip_prefix("artist:")
                    .and_then(|id| self.find_artist(id))
                    .map(|a| a.music_brainz_id.clone())
                    .filter(|m| !m.is_empty());
                let seeded = self.seeds.remove(&key).is_some();
                let old = self.cache.get_mut(&key).map(|c| &mut c.1);
                let old_missing = old.is_none();
                let join =
                    |old: &mut AnyData| pager!(v, b => merge(old, b, off, |(x, y)| x.id == y.id));
                let mut v = match old.and_then(join) {
                    None if off == 0 => v,
                    Some(v) => v,
                    _ => return Task::none(),
                };
                if let Some((m, (a, _))) = mb.zip(
                    Arc::get_mut(&mut v).and_then(|x| x.downcast_mut::<(Artist, Vec<Album>)>()),
                ) && a.music_brainz_id.is_empty()
                {
                    a.music_brainz_id = m;
                }
                let banner = key.starts_with("artist:") && self.cfg.settings.banners;
                let banner = v.downcast_ref::<(Artist, Vec<Album>)>().filter(|_| banner);
                let banner = banner.map(|(a, _)| a.banner_key());
                self.cache.insert(key.clone(), (Instant::now(), v));
                let mut tasks = Vec::new();
                if key == "lib" {
                    if self.catalog.is_some() {
                        self.starred.clear();
                        self.other_stars.iter_mut().for_each(HashMap::clear);
                    }
                    let old = self.catalog_at.is_some_and(|t| t.elapsed() > STALE);
                    tasks.extend(old.then(|| self.index_check()));
                    tasks.push(self.refresh_pages(false));
                }
                tasks.extend(banner.map(|k| self.request(&k, 0)));
                let setup = shot_key(self.shot.as_deref())
                    .is_some_and(|k| k == key || k == "liked" && key == "lib");
                tasks.extend(setup.then(|| self.apply_shot_setup()));
                let active =
                    key == self.key_of(&self.route) || (self.route == "home" && key == "lib");
                self.covers.wait |= off == 0 && !seeded && active && old_missing;
                tasks.push(self.disc_load());
                return Task::batch(tasks);
            }
            Message::Nav(r) => return self.nav(r),
            Message::Back | Message::Fwd => {
                let hi = match m {
                    Message::Back => self.hi.wrapping_sub(1),
                    _ => self.hi + 1,
                };
                if hi < self.history.len() && self.session.is_some() && self.modal.is_none() {
                    self.hi = hi;
                    return self.show();
                }
            }
            Message::Scrolled(off, view, content) => {
                let (key, step) = (self.route.clone(), self.row_h() as usize);
                let old = self.scrolls.insert(key.clone(), (off, view));
                let old = old.unwrap_or_default();
                let v = self.cache.get(&key).map(|c| &c.1);
                let more = v.and_then(|v| pager!(v, p => (p.0.len() < p.1).then_some(p.0.len())));
                let more = more.filter(|_| content > 0.0 && off + view * 3.0 >= content);
                let more = Task::batch(more.map(|n| self.request(&key, n)));
                let moved = old.0 as usize / step != off as usize / step || old.1 != view;
                return Task::batch([more, Task::batch(moved.then(|| self.disc_load()))]);
            }
            Message::Search(q) => {
                self.search_stop[0] = None;
                self.search_q = q;
                let q = self.search_q.trim();
                let r = if q.is_empty() {
                    "search".into()
                } else {
                    format!("search:{q}")
                };
                return match (r == self.route, self.route.starts_with("search")) {
                    (true, _) => {
                        let k = self.key_of(&r);
                        self.request(&k, 0)
                    }
                    (false, true) => {
                        self.history.truncate(self.hi + 1);
                        self.history[self.hi] = r;
                        self.show()
                    }
                    (false, false) => self.nav(r),
                };
            }
            Message::Noop => {}
            Message::Play(songs, i, source) => {
                self.ctx.clear();
                return self.start(songs.into(), source, i, self.shuffle.is_some());
            }
            Message::PlayQueue(i) => {
                self.replace_play();
                return self.play_index(i, 0.0);
            }
            Message::Toggle if !self.loaded => return self.play_index(self.index, self.position),
            Message::Toggle => {
                self.playing = !self.playing;
                self.player.iter().for_each(|p| p.set_paused(!self.playing));
                let l = self.listen(self.playing);
                if self.playing {
                    return l;
                }
                self.position = self.pos();
                return Task::batch([l, self.save_queue()]);
            }
            Message::Prev
                if self.index == 0
                    || self.pos() > 3.0
                        && self.current_song().is_some_and(|s| s.url.is_empty()) =>
            {
                return self.update(Message::Seek(0.0));
            }
            Message::Prev => return self.play_index(self.index - 1, 0.0),
            Message::Next(manual) => {
                return match self.next_index(manual) {
                    Some(n) => self.play_index(n, 0.0),
                    None => {
                        let done = self.halt();
                        (self.index, self.position, self.os.4) = (0, 0.0, true);
                        Task::batch([done, self.save_later()])
                    }
                };
            }
            Message::Seek(pos) => {
                let song = self.current_song().filter(|s| s.url.is_empty());
                let Some(dur) = song.map(|s| s.duration) else {
                    return Task::none();
                };
                let pos = pos.clamp(0.0, dur.max(0.0));
                let again = pos < 5.0 && self.pos() > 10.0;
                (self.position, self.lyric, self.os.4) = (pos, true, true);
                self.player.iter().for_each(|p| p.seek(pos));
                let save = self.save_later();
                if again {
                    let done = self.listen(false);
                    (self.scrobbled, self.heard) = (false, 0.0);
                    return Task::batch([done, self.listen(self.playing), save]);
                }
                return save;
            }
            Message::Shuffle => {
                self.qmove = None;
                let cur = self.current_song().map_or(0, |_| self.real_at(self.index));
                (self.shuffle, self.index) = match self.shuffle {
                    Some(_) => (None, cur),
                    None => (Some(shuffle(0..self.queue.len(), cur)), 0),
                };
                self.queue_next_refresh();
                if self.queue.is_empty() {
                    return Task::none();
                }
                return self.save_later();
            }
            Message::Vol(v) => (self.volume, self.cfg.settings.volume, self.muted) = (v, v, false),
            Message::Step(true, d) => {
                let v = self.volume + d * self.cfg.settings.vol_step / 100.0;
                return self.update(Message::Vol(v.clamp(0.0, 1.0)));
            }
            Message::Step(false, d) => {
                let to = self.pos() + d * self.cfg.settings.seek_secs;
                return self.update(Message::Seek(to.max(0.0)));
            }
            Message::Star(k, mut ids, on) => {
                self.menu = None;
                if self.route == "liked" && !on && k == 2 {
                    (self.sel, self.picked) = (None, BTreeSet::new());
                    self.hover = self.hover.take().filter(|h| !h.starts_with("liked#"));
                }
                let mut seen = HashSet::new();
                ids.retain(|id| seen.insert(id.clone()));
                let mut data = Trio::default();
                let mut found = self.find_songs(if k == 2 { &ids } else { &[] });
                let was = |id: &Id| match k {
                    0 => self.find_artist(id).cloned().map(|mut a| {
                        let was = std::mem::replace(&mut a.starred, true);
                        data.0.extend(on.then_some(a));
                        was
                    }),
                    1 => self.find_album(id).map(|mut a| {
                        let was = std::mem::replace(&mut a.starred, true);
                        data.1.extend(on.then_some(a));
                        was
                    }),
                    _ => found.next().flatten().map(|s| {
                        data.2.extend(on.then(|| Song {
                            starred: true,
                            ..s.clone()
                        }));
                        s.starred
                    }),
                };
                let was: Vec<_> = ids.iter().map(was).collect();
                let mut undo: Vec<_> = ids
                    .iter()
                    .zip(was)
                    .map(|(id, was)| self.star_state(k, id).or(was) != Some(on))
                    .collect();
                drop(found);
                let mut positions = Vec::new();
                self.star(k, &ids, on, &mut data, &mut positions, Some(&mut undo));
                let was = undo.into_iter().map(|c| Some(u8::from(c != on)));
                let items = ids.iter().map(|id| (k, id.clone())).zip(was).collect();
                let mut kinds: [Vec<Id>; 3] = Default::default();
                kinds[2 - k] = ids;
                let send = |s: Session| async move { s.star(&kinds, on).await };
                let fail = "Could not update Your Library.";
                return self.put(items, on.into(), send, fail, move |a, back| {
                    let ids: Vec<_> = back.into_iter().map(|((_, id), _)| id).collect();
                    a.star(k, &ids, !on, &mut data, &mut positions, None);
                });
            }
            Message::Rate(id, n) => {
                let old = self.ratings.insert(id.clone(), n);
                self.edit::<Lib>("lib", |l| l.seen.clear());
                self.menu = None;
                let items = vec![((3, id.clone()), old)];
                let rate = |s: Session| async move { s.rate(&id, n).await };
                return self.put(items, n, rate, "Could not set the rating.", |a, back| {
                    for ((_, id), old) in back {
                        match old {
                            Some(v) => a.ratings.insert(id, v),
                            None => a.ratings.remove(&id),
                        };
                    }
                });
            }
            Message::Queue(mut songs, next) => {
                (self.qmove, self.menu) = (None, None);
                if songs.is_empty() {
                    return Task::none();
                }
                if !self.cfg.settings.queue_skip.is_empty() {
                    songs.retain(self.kept());
                }
                if songs.is_empty() {
                    return self.toast("The queue filter removed all the songs.");
                }
                let n = songs.len();
                let cur = self.current_song().map(|_| self.real_at(self.index));
                let q = cur.filter(|_| next).map_or(self.queue.len(), |r| r + 1);
                self.queue.insert(q, songs);
                if let Some(o) = &mut self.shuffle {
                    let (q32, n32) = (row32(q), row32(n));
                    o.iter_mut().filter(|x| **x >= q32).for_each(|x| *x += n32);
                    let (at, new) = match next {
                        true => ((self.index + 1).min(o.len()), (q32..q32 + n32).collect()),
                        false => (o.len(), shuffle(q..q + n, usize::MAX)),
                    };
                    o.splice(at..at, new);
                }
                return Task::batch([self.queue_edited(), self.toast("Added to queue")]);
            }
            Message::QDel(i) => {
                (self.qmove, self.menu) = (None, None);
                if i >= self.queue.len() || i == self.index {
                    return Task::none();
                }
                let ri = self.real_at(i);
                self.queue.remove(ri);
                if let Some(o) = &mut self.shuffle {
                    let ri = row32(ri);
                    o.retain(|&x| x != ri);
                    o.iter_mut().filter(|x| **x > ri).for_each(|x| *x -= 1);
                }
                self.index -= (i < self.index) as usize;
                return self.queue_edited();
            }
            Message::Menu(kind) => {
                let (x, y) = match *kind {
                    MenuKind::Create if self.lib_mini() => (64.0, 128.0),
                    MenuKind::Create => (self.lib_w() - 108.0, 123.0),
                    MenuKind::User => (self.view_size().0 - 338.0, 65.0),
                    MenuKind::View => {
                        let right = self.lib_w() + (self.pane_w() + self.main_w()) / 2.0;
                        (right - 148.0, cursor().1 + 24.0)
                    }
                    MenuKind::Disc => (crate::pages::disc_x(self), cursor().1 + 24.0),
                    MenuKind::LibSort => (self.lib_w() - 220.0, cursor().1 + 24.0),
                    _ => (cursor().0, cursor().1 + 8.0),
                };
                self.menu = Some(Menu {
                    x,
                    y,
                    dx: 0.0,
                    dy: y - cursor().1,
                    kind: *kind,
                    sub: 0,
                    sub_y: 0.0,
                    find: String::new(),
                    row: String::new(),
                });
                return Task::none();
            }
            Message::MenuBelow(m, dx, dy) => {
                let t = self.update(*m);
                let a = *ANCHOR.lock().expect("the anchor lock");
                if let Some(m) = &mut self.menu {
                    (m.x, m.y) = (a.x + dx, a.y + a.height + dy);
                    (m.dx, m.dy) = (a.width - 2.0 * dx, a.height / 2.0 + dy);
                }
                return t;
            }
            Message::MenuClose => {
                if self.menu.is_none() && self.modal.is_none() && self.recording.is_none() {
                    if self.full {
                        return self.set_full(false);
                    }
                    (self.sel, self.picked) = (None, BTreeSet::new());
                    (self.pl_find, self.lib_find, self.pl_more) = (None, None, None);
                }
                (self.menu, self.modal, self.recording, self.held) = (None, None, None, None);
                self.quick = None;
            }
            Message::Key(c, _) if self.recording.is_some() => {
                let id = self.recording.take().expect("a recording");
                let named = ["Tab", "Shift+Tab", "Enter", "Delete", "Backspace"];
                if c.starts_with("Arrow") || named.contains(&c.as_str()) {
                    return Task::none();
                }
                let keys = &mut self.cfg.settings.keys;
                for &(other, _, default, _) in &KEYS {
                    if other != id && keys.get(other).map_or(default, String::as_str) == c {
                        keys.insert(other.into(), String::new());
                    }
                }
                keys.insert(id.into(), c);
                return self.persist();
            }
            Message::Key(c, repeat) => {
                let open = self.session.is_some() && self.modal.is_none();
                let help = self.session.is_some() && matches!(self.modal, Some((_, 3)));
                let hit = KEYS.iter().find(|k| {
                    let ok = open || matches!(k.0, "close" | "quit") || help && k.0 == "shortcuts";
                    st.keys.get(k.0).map_or(k.2, String::as_str) == c && ok
                });
                let base = c.rsplit('+').next().filter(|_| !c.starts_with("C+"));
                let m = match (hit, base.unwrap_or_default()) {
                    (Some(k), _) => (k.3)(),
                    (_, "ArrowUp" | "ArrowDown") if self.quick.is_some() => {
                        let n = crate::pages::quick(self).len().max(1);
                        let step = if c.ends_with("Up") { n - 1 } else { 1 };
                        self.quick_at = (self.quick_at + step) % n;
                        let y = (self.quick_at as f32 * 64.0 - 200.0).max(0.0);
                        return op::scroll_to("quick list", AbsoluteOffset { x: 0.0, y });
                    }
                    (_, "Tab") => return self.focus_move(c.contains("Shift+")),
                    (_, "ArrowUp") if open => Message::Arrow(true),
                    (_, "ArrowDown") if open => Message::Arrow(false),
                    (_, "Enter") if open && self.menu.is_none() && self.sel.is_some() => {
                        let (k, n) = self.sel.clone().expect("a selection");
                        Message::PlayAt(k, n)
                    }
                    (_, "Delete" | "Backspace") if open && self.menu.is_none() => {
                        Message::DeleteSel
                    }
                    _ => return Task::none(),
                };
                let again = matches!(
                    m,
                    Message::Step(..)
                        | Message::Arrow(_)
                        | Message::Prev
                        | Message::Next(_)
                        | Message::Back
                        | Message::Fwd
                        | Message::CloseWindow
                );
                return Task::batch((again || !repeat).then(|| self.update(m)));
            }
            Message::PlAdd(pid, ids) => {
                if self.modal.as_ref().is_some_and(|m| m.1 == 7) {
                    (self.modal, self.held) = (None, None);
                }
                return self.pl_send(pid, ids, Vec::new());
            }
            Message::PlNew(name, ids) => {
                self.menu = None;
                let n = self.data::<Lib>("lib").map_or(0, |l| l.playlists.len()) + 1;
                let name = match name.is_empty() {
                    true => format!("My Playlist #{n}"),
                    false => name,
                };
                let make = |s: Session| async move { s.playlist_create(&name, &ids).await };
                return self.write(make, |a, r: anyhow::Result<Playlist>| {
                    let p = match r {
                        Ok(p) => p,
                        Err(e) => return a.toast(&format!("Could not make the playlist. {e}")),
                    };
                    let route = format!("playlist:{}", p.id);
                    let name = p.name.to_lowercase();
                    a.edit::<Lib>("lib", |l| {
                        let at = l
                            .playlists
                            .partition_point(|x| x.name.to_lowercase() < name);
                        l.playlists.insert(at, p);
                    });
                    a.nav(route)
                });
            }
            Message::PlDel(id) => {
                (self.menu, self.modal) = (None, None);
                let r = format!("playlist:{id}");
                let undo = self.undo_pl(&id);
                self.edit::<Lib>("lib", |l| l.playlists.retain(|p| p.id != id));
                self.cache.remove(&r);
                self.dirty.remove(&r);
                let back = Task::batch((self.route == r).then(|| self.nav("home".into())));
                let (mut h, mut hi) = (Vec::new(), 0);
                for (i, k) in std::mem::take(&mut self.history).into_iter().enumerate() {
                    if k != r && h.last() != Some(&k) {
                        h.push(k);
                    }
                    if i == self.hi {
                        hi = h.len() - 1;
                    }
                }
                (self.history, self.hi) = (h, hi);
                let del = |s: Session| async move { s.playlist_delete(&id).await };
                let sent = self.write(del, |a, r| {
                    let Err(e) = r else {
                        return Task::none();
                    };
                    let note = a.toast(&format!("Could not delete the playlist. {e}"));
                    Task::batch([undo(a), note])
                });
                return Task::batch([back, sent]);
            }
            Message::PlRemove(mut idx) => {
                let Some(pid) = self.route.strip_prefix("playlist:").map(Arc::from) else {
                    return Task::none();
                };
                idx.sort_unstable();
                idx.dedup();
                let page = self.data::<(Playlist, Vec<Song>)>(&self.route);
                let song = |i: usize| page.and_then(|p| p.1.get(i));
                idx.retain(|(i, id)| song(*i).is_some_and(|s| s.id == *id));
                let idx: Vec<_> = idx.into_iter().map(|row| row.0).collect();
                if idx.is_empty() {
                    return Task::none();
                }
                (self.sel, self.picked) = (None, BTreeSet::new());
                return self.pl_send(pid, Vec::new(), idx);
            }
            Message::Radio(id) => {
                self.menu = None;
                let similar = |s: Session| async move { s.similar_songs(&id, 30).await };
                let seq = self.replace_play();
                let ok = move |a: &mut App, v: Vec<Song>| match () {
                    _ if a.play_seq != seq => Task::none(),
                    _ if v.is_empty() => a.toast("No similar songs were found."),
                    _ => a.update(Message::Play(v, 0, "Radio".into())),
                };
                return self.call(similar, "Could not start the radio.", ok);
            }
            Message::Panel(n) => {
                self.queue_y = 0.0;
                self.panel = if self.panel == n { 0 } else { n };
                if self.panel != 4 {
                    self.pl_more = None;
                }
                let scan = (self.panel == 3).then(scan_devices);
                let find = (self.panel == 4).then(|| op::focus("pladd"));
                let t = [self.about(), self.history()];
                return Task::batch(t.into_iter().chain(scan).chain(find));
            }
            Message::Drag(d) => {
                self.drag = d;
                if d.is_none() {
                    return self.persist();
                }
            }
            Message::LSubmit if self.login.busy => {}
            Message::LSubmit => {
                let l = &mut self.login;
                if let Some(n) = [&l.url, &l.user].iter().position(|v| v.trim().is_empty()) {
                    l.error = ["Enter the server address.", "Enter the username."][n].into();
                    return op::focus(format!("login{n}"));
                }
                (l.busy, l.error) = (true, String::new());
                return login(l.url.clone(), l.user.clone(), l.pass.clone());
            }
            Message::LogOut => {
                let gone = self.cfg.active.take().map(|id| {
                    self.cfg.servers.retain(|s| s.id != id);
                    blocking("", move || config::forget(&id))
                });
                let h = self.reset();
                self.session = None;
                let (t, n) = (self.persist(), self.nav("login".into()));
                return Task::batch([h, t, n].into_iter().chain(gone));
            }
            Message::UseServer(id) => {
                let Some(srv) = self.cfg.servers.iter().find(|s| s.id == id).cloned() else {
                    return Task::none();
                };
                self.cfg.active = Some(id);
                let (t, h) = (self.persist(), self.reset());
                (self.session, self.login.busy) = (Some(Session::new(srv)), false);
                let (sync, n) = (self.sync_index(), self.nav("home".into()));
                return Task::batch([h, t, n, self.restore(), sync]);
            }
            Message::DropServer(id) => {
                self.cfg.servers.retain(|s| s.id != id);
                let gone = blocking("", move || config::forget(&id));
                return Task::batch([self.persist(), gone]);
            }
            Message::Do(Act(f)) => return f(self),
            Message::ClearCache => {
                let want = std::mem::take(&mut self.covers.want);
                (self.covers, self.covers.want) = (Covers::default(), want);
                let rm = async {
                    use std::io::ErrorKind::DirectoryNotEmpty;
                    loop {
                        match tokio::fs::remove_dir_all(crate::api::cache_dir("")).await {
                            Err(e) if e.kind() == DirectoryNotEmpty => {}
                            r => return r,
                        }
                    }
                };
                return Task::perform(rm, |r| match r {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        say(format!("Could not clear the cache. {e}"))
                    }
                    _ => Message::Noop,
                })
                .chain(self.disk(None));
            }
            Message::Window(id, _) | Message::Minimized(id) if self.win != Some(id) => {}
            Message::Window(_, W::Focused) => self.hidden = false,
            Message::Window(id, W::Unfocused) => {
                self.recording = None;
                (self.drag, self.qmove, self.seek_preview) = (None, None, None);
                DOWN.store(false, Relaxed);
                MODS.store(0, Relaxed);
                let check = move |_| window::is_minimized(id);
                return later(0.3, Message::Noop)
                    .then(check)
                    .map(move |min| match min {
                        Some(true) => Message::Minimized(id),
                        _ => Message::Noop,
                    });
            }
            Message::Window(_, W::CloseRequested) => return self.handle(Message::CloseWindow),
            Message::Window(_, W::Opened { size: s, .. } | W::Resized(s)) => {
                return self.handle(Message::Resize(s.width, s.height));
            }
            Message::Window(..) => {}
            Message::Minimized(_) => {
                self.hidden = true;
                if st.min_tray && self.tray_host {
                    return self.hide();
                }
            }
            Message::CloseWindow if st.tray && self.tray_host => return self.hide(),
            Message::CloseWindow | Message::Close => {
                let save = self.save();
                let audio = self
                    .player
                    .take()
                    .map(|p| Task::perform(p.shutdown(), |()| Message::Noop));
                let save = Task::batch(audio.into_iter().chain([save]));
                drop(self.media.take());
                let late = later(3.0, Message::Noop).then(|_| iced::exit());
                return Task::batch([save.collect().then(|_| iced::exit()), late]);
            }
            Message::ShowWindow => {
                self.hidden = false;
                let Some(id) = self.win else {
                    return self.open(false);
                };
                let win = cfg!(windows) && !self.full;
                let show = win.then(|| window::set_mode(id, window::Mode::Windowed));
                let show = Task::batch(show).chain(window::minimize(id, false));
                return show.chain(window::gain_focus(id));
            }
            Message::Warm(r) => {
                self.aim = Some(r.clone());
                let id = r.strip_prefix("artist:").into_iter();
                let more = id.flat_map(|id| ["top", "info"].map(|k| format!("{k}:{id}")));
                let key = self.key_of(&r);
                let held = r
                    .strip_prefix("album:")
                    .is_some_and(|id| self.catalog.as_ref().is_some_and(|c| c.album(id).is_some()));
                let keys = std::iter::once(key.clone()).filter(|_| !held).chain(more);
                let mut tasks: Vec<_> = keys.map(|k| self.request(&k, 0)).collect();
                let cover = match r.split_once(':') {
                    Some(("album", id)) => self.find_album(id).map(|a| a.cover),
                    Some(("playlist", id)) => self.playlist(id).map(|p| p.cover.clone()),
                    Some(("artist", id)) => self.find_artist(id).map(|a| a.cover.clone()),
                    _ => None,
                };
                let size = self.bucket(crate::pages::art_px(self));
                let banner = r
                    .strip_prefix("artist:")
                    .filter(|_| self.cfg.settings.banners);
                let banner = banner.and_then(|_| self.data::<(Artist, Vec<Album>)>(&r));
                let banner = banner.map(|(a, _)| a.banner_key());
                let rest = move |a: &mut App| {
                    if a.aim.as_ref() != Some(&r) {
                        return Task::none();
                    }
                    let b = banner.as_ref().map(|b| a.request(b, 0));
                    let p = held.then(|| a.request(&key, 0));
                    let c = cover.as_deref().map(|c| (a.cover_key(c).to_owned(), size));
                    let c = a.want_covers(c.as_slice());
                    Task::batch(b.into_iter().chain(p).chain([c]))
                };
                tasks.push(later(0.15, task(rest)));
                return Task::batch(tasks);
            }
            Message::PlayCtx(key, mode) => return self.play_from(key, mode, None),
            Message::LibMenu(route) => {
                let kind = match route.split_once(':') {
                    Some(("playlist", id)) => self.playlist(id).cloned().map(MenuKind::Playlist),
                    Some(("album", id)) => {
                        self.find_album(id).map(|a| MenuKind::Album(Box::new(a)))
                    }
                    Some(("artist", id)) => self.find_artist(id).cloned().map(MenuKind::Artist),
                    _ => None,
                };
                return kind.map_or_else(Task::none, |k| self.update(Message::Menu(Box::new(k))));
            }
            Message::AddCtx(route, pid) => {
                self.menu = None;
                let add = move |a: &mut App, ids: Vec<Id>, src| {
                    if ids.is_empty() {
                        return a.toast("Nothing to add.");
                    }
                    a.update(if pid.is_empty() {
                        Message::PlNew(src, ids)
                    } else {
                        Message::PlAdd(pid, ids)
                    })
                };
                if let Some((v, src)) = self.songs_of(&route)
                    && !v.0.is_empty()
                    && !self.partial(&route)
                {
                    let ids = v
                        .iter()
                        .filter(|s| !s.is_dir)
                        .map(|s| s.id.clone())
                        .collect();
                    let name = src.to_owned();
                    return add(self, ids, name);
                }
                return self.load_songs(
                    route,
                    false,
                    "Nothing to add.",
                    "Could not add the songs.",
                    move |a, v, src| add(a, v.into_iter().map(|s| s.id).collect(), src),
                );
            }
            Message::RowMenu(key, n) => {
                if !self.sel.as_ref().is_some_and(|s| s.0 == key) || !self.picked.contains(&n) {
                    (self.sel, self.picked, self.anchor) = (Some((key.clone(), n)), [n].into(), n);
                }
                let Some((list, _)) = self.songs_of(&key) else {
                    return Task::none();
                };
                let row = |&i: &usize| list.get(i).is_some_and(|s| !s.is_dir);
                let idx = self.picked.iter().copied().filter(row);
                let songs: Vec<_> = idx.clone().map(|i| list.at(i).clone()).collect();
                if songs.is_empty() {
                    return Task::none();
                }
                let remove = self.mine_pl(&key).then(|| {
                    let rm = idx.map(|i| (self.orig(&key, i), list.at(i).id.clone()));
                    ("Remove from this playlist", Message::PlRemove(rm.collect()))
                });
                let t = self.update(Message::Menu(Box::new(MenuKind::Song(songs, remove))));
                if let Some(m) = &mut self.menu {
                    m.row = format!("{key}#{n}");
                }
                return t;
            }
            Message::SelectAll => {
                if let Some((list, _)) = self.songs_of(&self.route) {
                    self.picked = (0..list.len()).filter(|&i| !list.at(i).is_dir).collect();
                    self.anchor = self.picked.first().copied().unwrap_or(0);
                    self.sel = self.picked.first().map(|&i| (self.route.clone(), i));
                }
            }
            Message::DeleteSel => {
                let mine = self.sel.as_ref().is_some_and(|s| s.0 == self.route);
                if mine
                    && self.mine_pl(&self.route)
                    && let Some((list, _)) = self.songs_of(&self.route)
                {
                    let row =
                        |&i: &usize| Some((self.orig(&self.route, i), list.get(i)?.id.clone()));
                    let idx = self.picked.iter().filter_map(row).collect();
                    return self.update(Message::PlRemove(idx));
                }
            }
            Message::PlayAt(key, n) => return self.play_from(key, 0, Some(n)),
            Message::Arrow(up) if self.menu.is_some() => return self.focus_move(up),
            Message::Arrow(_) if self.modal.is_some() => {}
            Message::Arrow(up) => {
                use crate::pages::DIR_Y;
                let Some((key, n)) = self.sel.clone() else {
                    return Task::none();
                };
                let Some(list) = self.songs_of(&key).map(|x| x.0).filter(|l| !l.is_empty()) else {
                    return Task::none();
                };
                let kind = key.split(':').next().unwrap_or_default();
                let len = match kind {
                    "artist" => list.len().min([5, 10][usize::from(self.popular_all)]),
                    _ => list.len(),
                };
                let (step, n) = (|&i: &usize| !list.at(i).is_dir, n.min(len - 1));
                let n = match up {
                    true => (0..n).rev().find(step),
                    false => (n + 1..len).find(step),
                }
                .unwrap_or(n);
                self.pick(key.clone(), n);
                if key != self.route {
                    return Task::none();
                }
                let discs = self
                    .disc_headers(&key)
                    .map_or(0, |h| h.1.partition_point(|&(_, first)| first <= n));
                let more = self
                    .cache
                    .get(&key)
                    .and_then(|(_, v)| {
                        pager!(v, p => (p.0.len() < p.1 && n + 20 >= p.0.len()).then_some(p.0.len()))
                    })
                    .map(|off| self.request(&key, off));
                let top = match kind {
                    "folder" => DIR_Y,
                    _ => crate::pages::list_y(self),
                };
                let top = top + (n + discs) as f32 * self.row_h();
                let (off, view) = (self.at.get(), self.scroll().1);
                let to = match () {
                    _ if top < off + 100.0 => top - 100.0,
                    _ if top + self.row_h() > off + view => top + self.row_h() - view,
                    _ => return Task::batch(more),
                };
                self.scrolls.insert(key, (to.max(0.0), view));
                return Task::batch(more.into_iter().chain([self.scroll_to(to.max(0.0))]));
            }
            Message::Resize(w, h) if w <= 100.0 || h <= 100.0 => {}
            Message::Resize(w, h) => {
                let size = (w * self.scale(), h * self.scale());
                if self.full {
                    self.full_size = Some(size);
                } else {
                    self.cfg.settings.window = size;
                }
                self.scrolls.values_mut().for_each(|s| s.1 = h - 152.0);
                return self.disc_load();
            }
            Message::Modal(id, kind) => {
                self.menu = None;
                if let 5 | 6 = kind {
                    let k = format!("{}:{id}", ["song", "artist"][kind as usize - 5]);
                    let load = self.request(&k, 0);
                    self.modal = Some((id, kind));
                    return load;
                }
                let Some(p) = self.playlist(&id) else {
                    return self.toast("The playlist is not available.");
                };
                if kind == 1 {
                    (self.new_pl, self.new_pl_desc, self.new_pl_public) = (
                        p.name.clone(),
                        Some(text_editor::Content::with_text(&p.comment)),
                        p.public,
                    );
                }
                self.modal = Some((id, kind));
                let all = op::select_all(iced::widget::Id::new("layer"));
                return layer_focus(true, |_, n| n.min(2) - 1).chain(all);
            }
            Message::Edit(id, name, comment, public) => {
                (self.menu, self.modal) = (None, None);
                let key = format!("playlist:{id}");
                let undo = self.undo_pl(&id);
                if self.ctx == key {
                    self.source.clone_from(&name);
                }
                let set = |p: &mut Playlist| {
                    (p.name, p.comment, p.public) = (name.clone(), comment.clone(), public)
                };
                self.edit_pl(&id, set);
                self.edit::<(Playlist, Vec<Song>)>(&key, |(p, _)| set(p));
                let pid = id.clone();
                let edit = |s: Session| async move {
                    let (n, c) = (Some(name.as_str()), Some(comment.as_str()));
                    s.playlist_update(&pid, n, c, Some(public), &[], &[]).await
                };
                return self.pl_change(id, undo, false, 0, edit);
            }
        }
        Task::none()
    }

    fn logged_in(&mut self, r: Result<Session, String>) -> Task<Message> {
        if !self.login.busy {
            return Task::none();
        }
        let mut s = match r {
            Ok(s) => s,
            Err(e) => {
                (self.login.busy, self.login.error) = (false, e);
                return Task::none();
            }
        };
        let same = |x: &&crate::api::Server| (&x.url, &x.user) == (&s.server.url, &s.server.user);
        if let Some(old) = self.cfg.servers.iter().find(same) {
            s.server.id.clone_from(&old.id);
        }
        let (id, pass) = (s.server.id.clone(), self.login.pass.clone());
        let key = id.clone();
        let kept = match self.login.remember {
            true => blocking("", move || config::remember(&key, &pass)),
            false => blocking("", move || config::forget(&key)),
        };
        let h = Task::batch(self.session.is_some().then(|| self.reset()));
        self.cfg.servers.retain(|x| x.id != id);
        self.cfg.servers.push(s.server.clone());
        (self.cfg.active, self.session, self.login) = (Some(id), Some(s), Login::default());
        self.route.clear();
        self.history.clear();
        let to = shot_key(self.shot.as_deref()).unwrap_or_else(|| "home".into());
        let sync = self.sync_index();
        let (t, n) = (self.persist(), self.nav(to));
        Task::batch([h, t, n, self.restore(), sync, kept])
    }

    fn expired(&mut self, key: String) -> Task<Message> {
        self.pending.retain(|p| !p.starts_with(&format!("{key}#")));
        let Some(session) = &self.session else {
            return Task::none();
        };
        self.expired.0.push(key);
        if self.expired.0.len() > 1 {
            return Task::none();
        }
        let srv = &session.server;
        let (id, url, user) = (srv.id.clone(), srv.url.clone(), srv.user.clone());
        let ok = self.expired.1.is_none_or(|t| t.elapsed() > STALE);
        let lookup = id.clone();
        let again = async move {
            anyhow::ensure!(ok, "The server refused the new session.");
            match off(move || config::recall(&lookup)).await? {
                Some(p) => Session::login(&url, &user, &p).await.map(Some),
                None => Ok(None),
            }
        };
        let done = move |a: &mut App, r: anyhow::Result<Option<Session>>| {
            let keys = std::mem::take(&mut a.expired.0);
            let cur = a.session.as_mut().expect("a session");
            let note = match r {
                Ok(Some(s)) => {
                    cur.renew(s.server);
                    let saved = a.cfg.servers.iter_mut().find(|v| v.id == id);
                    saved.into_iter().for_each(|v| *v = cur.server.clone());
                    a.expired.1 = Some(Instant::now());
                    None
                }
                Ok(None) => {
                    Some("The server session expired. Log in again to use all functions.".into())
                }
                Err(e) => Some(format!("Could not log in again. {e}")),
            };
            cur.server.native &= note.is_none();
            let toast = note.map(|n| a.toast(&n));
            a.stale.extend(keys.iter().cloned());
            let load = keys.iter().map(|k| a.request(k, 0)).collect::<Vec<_>>();
            Task::batch(load.into_iter().chain(toast).chain([a.persist()]))
        };
        self.ask(|_| again, done)
    }

    fn opened(
        &mut self,
        id: window::Id,
        hwnd: isize,
        minimize: bool,
        at: [f32; 3],
    ) -> Task<Message> {
        if self.win != Some(id) {
            return Task::none();
        }
        if self.tray.is_none() {
            match crate::tray::spawn(CH.0.clone()) {
                Ok((tray, host)) => (self.tray, self.tray_host) = (Some(tray), host),
                Err(e) => eprintln!("The tray icon is not available. {e}"),
            }
        }
        let scroll = [crate::view::SCROLL, "library", "queue"]
            .into_iter()
            .zip(at);
        let scroll = scroll.map(|(id, y)| op::scroll_to(id, AbsoluteOffset { x: 0.0, y }));
        let scroll = Task::batch(scroll);
        let media = self.media.is_none().then(|| self.media_init(hwnd));
        let st = &self.cfg.settings;
        let min = if !minimize {
            Task::none()
        } else if self.tray_host && (st.tray || st.min_tray) {
            self.hide()
        } else {
            self.hidden = true;
            window::set_mode(id, window::Mode::Windowed).chain(window::minimize(id, true))
        };
        let max = self.maximized.then(|| window::maximize(id, true));
        Task::batch([scroll, min].into_iter().chain(media).chain(max))
    }

    pub fn view(&self) -> iced::Element<'_, Message> {
        self.covers.used.set(0);
        let body = crate::view::view(self);
        let mut frame = self.covers.frame.borrow_mut();
        frame.truncate(self.covers.used.get());
        let changed = *frame != self.covers.shown || (self.covers.wait && self.covers.disk == 0);
        let load = !self.hidden && self.session.is_some() && changed;
        crate::view::smooth(
            body,
            self.cfg.settings.smooth,
            crate::pages::lyric_line(self),
            load,
        )
    }

    pub fn title(&self) -> String {
        let s = self.current_song().filter(|_| self.playing);
        s.map_or_else(
            || "Navify".into(),
            |s| format!("{} \u{2022} {}", s.title, s.artist),
        )
    }

    pub fn subscription(&self) -> iced::Subscription<Message> {
        use iced::keyboard::Event as K;
        use iced::mouse::{Button, Event as M};
        use iced::{Event, event, window::Event as W};
        let mut subs = vec![
            event::listen_with(|e, status, id| match e {
                Event::Window(
                    e @ (W::Focused
                    | W::Unfocused
                    | W::CloseRequested
                    | W::Opened { .. }
                    | W::Resized(_)),
                ) => Some(Message::Window(id, e)),
                Event::Keyboard(K::KeyPressed {
                    key,
                    physical_key,
                    modifiers,
                    repeat,
                    ..
                }) => keys(&key, key.to_latin(physical_key), modifiers, repeat, status),
                Event::Mouse(M::ButtonPressed(Button::Back)) => Some(Message::Back),
                Event::Mouse(M::ButtonPressed(Button::Forward)) => Some(Message::Fwd),
                _ => None,
            }),
            iced::Subscription::run(|| {
                iced::stream::channel(8, async |mut tx| {
                    let rx = CH.1.lock().expect("event channel").take();
                    let mut rx = rx.expect("one listener");
                    while let Some(m) = rx.recv().await {
                        let _ = iced::futures::SinkExt::send(&mut tx, m).await;
                    }
                })
            }),
        ];
        if self.drag.is_some() {
            subs.push(event::listen_with(|e, _, _| match e {
                Event::Mouse(M::CursorMoved { position: p }) => Some(act(move |a| {
                    let (vw, s) = (a.view_size().0, &mut a.cfg.settings);
                    match a.drag {
                        Some(0) if p.x < 208.0 => s.lib_collapsed = true,
                        Some(0) => {
                            (s.panels.0, s.lib_collapsed) = ((p.x - 8.0).clamp(280.0, 480.0), false)
                        }
                        Some(_) => s.panels.1 = (vw - 8.0 - p.x).clamp(280.0, 420.0),
                        None => {}
                    }
                })),
                Event::Mouse(M::ButtonReleased(_)) => Some(Message::Drag(None)),
                _ => None,
            }));
        }
        if self.qmove.is_some() {
            subs.push(event::listen_with(|e, _, _| {
                matches!(e, Event::Mouse(M::ButtonReleased(_))).then(|| task(App::q_drop))
            }));
        }
        if self.playing
            && !self.hidden
            && (self.route == "lyrics" || self.panel == 1)
            && let Some(ms) = crate::pages::lyric_wait(self)
        {
            let tick = iced::time::every(Duration::from_millis(ms));
            subs.push(tick.map(|_| act(|a| a.position = a.pos())));
        }
        iced::Subscription::batch(subs)
    }
}

type Rx = Mutex<Option<UnboundedReceiver<Message>>>;
static CH: LazyLock<(UnboundedSender<Message>, Rx)> = LazyLock::new(|| {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    (tx, Mutex::new(Some(rx)))
});

#[cfg(test)]
mod tests;
