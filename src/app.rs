use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::{replace, take};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use iced::advanced::graphics::text::font_system;
use iced::keyboard::Modifiers;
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
pub(crate) type Effect = Option<Task<Message>>;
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
    task(move |a| (f(a), Effect::None).1)
}

pub fn with<A: Clone + Send + Sync + 'static, T: Into<Effect> + 'static>(
    f: fn(&mut App, A) -> T,
    a: A,
) -> Message {
    task(move |app| f(app, a.clone()))
}

pub fn set<T: Clone + Send + Sync + 'static>(f: fn(&mut config::Settings, T), v: T) -> Message {
    task(move |a| {
        let old = a.cfg.settings.clone();
        f(&mut a.cfg.settings, v.clone());
        a.settings(old)
    })
}

pub fn menu_below(open: Message, dx: f32, dy: f32) -> Message {
    task(move |a| {
        let task = a.handle(open.clone());
        let b = *ANCHOR.lock().expect("the anchor lock");
        if let Some(m) = &mut a.menu {
            (m.x, m.y) = (b.x + dx, b.y + b.height + dy);
            (m.dx, m.dy) = (b.width - 2.0 * dx, b.height / 2.0 + dy);
        }
        task
    })
}

fn scan_devices() -> Task<Message> {
    Task::perform(off(navify_audio::devices), |devices| {
        let devices = devices.map(|v| Arc::new(v) as AnyData);
        task(move |a| a.page_loaded("devices".into(), 0, devices.clone()))
    })
}

fn blocking<E: std::fmt::Display + Send + 'static>(
    fail: &'static str,
    f: impl FnOnce() -> Result<(), E> + Send + 'static,
) -> Task<Message> {
    Task::perform(off(f), move |r| {
        r.err().map_or(Message::Noop, |e| {
            let note = format!("{fail}{e:#}");
            task(move |a| a.toast(&note))
        })
    })
}

pub(super) fn shrink<K: Eq + std::hash::Hash, V>(m: &mut HashMap<K, V>) {
    if m.capacity() > 64 && m.capacity() > m.len() * 4 {
        m.shrink_to_fit();
    }
}

static SAVES: AtomicU64 = AtomicU64::new(1);

fn save_newest<E>(file: &str, n: u64, save: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
    static SAVED: [Mutex<u64>; 5] = [const { Mutex::new(0) }; 5];
    let i = ["config", "index", "data", "boot", "order"]
        .iter()
        .position(|f| *f == file)
        .expect("a known file");
    let mut saved = SAVED[i].lock().expect("save lock");
    if n > *saved {
        save()?;
        *saved = n;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn load_system_fonts() -> bool {
    use iced::advanced::graphics::text::cosmic_text::fontdb;
    let mut db = fontdb::Database::new();
    db.set_monospace_family("Noto Sans Mono");
    db.set_sans_serif_family("Open Sans");
    db.set_serif_family("DejaVu Serif");
    db.load_system_fonts();
    if db.is_empty() {
        return false;
    }
    let mut fonts = font_system().write().expect("font system");
    let dst = fonts.raw().db_mut();
    let bundled = |face: &fontdb::FaceInfo| matches!(face.source, fontdb::Source::Binary(_));
    let early: Vec<_> = dst.faces().filter(|f| !bundled(f)).map(|f| f.id).collect();
    early.into_iter().rev().for_each(|id| dst.remove_face(id));
    let mut faces: Vec<_> = db.faces().cloned().collect();
    faces.sort_by_key(|f| (f.monospaced, !f.families[0].0.contains("Sans")));
    for mut face in faces {
        face.id = fontdb::ID::dummy();
        dst.push_face_info(face);
    }
    dst.set_serif_family(db.family_name(&fontdb::Family::Serif));
    dst.set_sans_serif_family(db.family_name(&fontdb::Family::SansSerif));
    dst.set_cursive_family(db.family_name(&fontdb::Family::Cursive));
    dst.set_fantasy_family(db.family_name(&fontdb::Family::Fantasy));
    dst.set_monospace_family(db.family_name(&fontdb::Family::Monospace));
    fonts.load_font(std::borrow::Cow::Owned(Vec::new()));
    true
}

pub(crate) fn later(secs: f32, m: Message) -> Task<Message> {
    let dur = Duration::try_from_secs_f32(secs.max(0.0)).unwrap_or(Duration::MAX);
    Task::perform(tokio::time::sleep(dur), move |()| m)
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
    Nav(String),
    Back,
    Forward,
    Play(Vec<Song>, usize, String, f32),
    PlayFrom(String, u8, Option<usize>),
    Toggle,
    Prev,
    Next,
    Volume(f32),
    Step(bool, f32),
    MenuClose,
    AddToPlaylist(Id, Vec<Id>),
    Panel(u8),
    Hover(Arc<str>, bool),
    Do(Arc<Action>),
    LogOut,
    Noop,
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

    player: Option<navify_audio::Player>,
    pub queue: Queue,
    pub source: Source,
    pub playing: bool,
    loaded: bool,
    pub position: f32,
    pub seek_preview: Option<f32>,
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
    #[cfg(target_os = "linux")]
    pub dark_title: Option<bool>,
    pub hidden: bool,
    pub full: bool,

    pub search: Search,
    pub lyrics: LyricsLoad,

    pub panel: u8,
    pub(crate) drag: Option<u8>,
    pub queue_drag: Option<(usize, usize)>,
    pub track_drag: Option<TrackDrag>,
    queue_y: [Cell<f32>; 2],
    pub recent_tab: bool,
    pub lyric: bool,
    pub lib_filter: u8,
    pub lib_scroll: Cell<f32>,
    pub(crate) sidebar: PageIndex<Sidebar, Vec<u32>>,

    pub menu: Option<Menu>,
    pub modal: Option<(Id, u8)>,
    pub held_message: Option<Message>,
    confirmed: bool,
    pub recording: Option<&'static str>,
    recorded: String,
    pub toast: Option<(u64, String)>,
    toast_seq: u64,

    pub selection: Selection,
    pub hover: Option<String>,
    pub form: PlaylistForm,
    playlist_view: Option<PlaylistView>,
    pub artist: ArtistView,
    headers: PageIndex<(), DiscHeaders>,
}

pub struct Loaded {
    cfg: Config,
    session: Option<Session>,
    route: String,
    window: Window,
    pages: Pages,
    covers: Covers,
    slow_covers: Effect,
    rest: Option<Option<RawPages>>,
}

impl App {
    #[cfg(target_os = "linux")]
    pub(crate) fn clear_media(&mut self) {
        self.media.take_if(|m| m.stopped());
    }

    pub fn load() -> Loaded {
        let cfg = Config::load();
        let mut servers = cfg.servers.iter();
        let active = servers.find(|s| Some(&s.id) == cfg.active.as_ref());
        let session = active.cloned().map(Session::new);
        let pages = session.as_ref().and_then(|s| load_pages(&s.server.id));
        let (cache, rest) = pages.unzip();
        let route = session.as_ref().map_or("login", |_| "home").to_string();
        let mut app = Self::default();
        app.window.scale = cfg.settings.scale;
        app.pages.cache = cache.unwrap_or_default();
        (app.cfg, app.session, app.route) = (cfg, session, route);
        let slow_covers = app.preload_home();
        app.covers.wait = app.covers.disk_reads > 0;
        Loaded {
            cfg: app.cfg,
            session: app.session,
            route: app.route,
            window: app.window,
            pages: app.pages,
            covers: app.covers,
            slow_covers,
            rest,
        }
    }

    pub fn boot(loaded: Loaded) -> (Self, Task<Message>) {
        let mut app = Self {
            loud: loaded.cfg.settings.volume,
            history: History::new(&loaded.route),
            cfg: loaded.cfg,
            session: loaded.session,
            route: loaded.route,
            window: loaded.window,
            pages: loaded.pages,
            covers: loaded.covers,
            ..Self::default()
        };
        app.queue.shuffle = app.cfg.settings.shuffle.then(Vec::new);
        let device = app.cfg.settings.device.clone();
        let player = tokio::runtime::Handle::try_current().ok().map(|rt| {
            Task::perform(off(Session::client), move |client| {
                let (p, mut ev) = navify_audio::Player::new(rt.clone(), client);
                p.set_device(&device);
                rt.spawn(async move {
                    while let Some((n, e)) = ev.recv().await {
                        let _ = CH.0.send(task(move |a| a.audio_event(n, e.clone())));
                    }
                });
                let p = Mutex::new(Some(p));
                act(move |a| {
                    let Some(p) = p.lock().expect("player").take() else {
                        return;
                    };
                    p.set_device(&a.cfg.settings.device);
                    p.set_volume(either(a.muted, 0.0, a.cfg.settings.volume));
                    p.set_crossfade(a.cfg.settings.crossfade_secs);
                    a.player = Some(p);
                    if a.loaded {
                        if let Some(song) = a.current_song().cloned() {
                            let track = a.track(&song);
                            let p = a.player.as_ref().expect("player");
                            p.play(track, a.position);
                            if !a.playing {
                                p.set_paused(true);
                            }
                            a.queue_next_refresh();
                        }
                    } else {
                        a.warm_current();
                    }
                })
            })
        });
        #[cfg(target_os = "linux")]
        {
            app.dark_title = Some(crate::power::initial_dark().unwrap_or(true));
        }
        let open = app.boot_window();
        let start = if let Some(s) = &app.session {
            let ext = later(
                0.15,
                reply(s.guard(), |a| {
                    a.ask(
                        |s| async move { s.extensions().await },
                        |a, extensions| {
                            let server = &mut a.session.as_mut().expect("a session").server;
                            server.ext = extensions.ok().filter(|ext| server.ext != *ext)?;
                            a.pages.cache.retain(|key, _| !key.starts_with("lyrics:"));
                            batch![a.persist(), a.about()]
                        },
                    )
                }),
            );
            batch![app.open_session(), ext]
        } else if let [Ok(url), Ok(user), Ok(pass)] =
            ["NAVIFY_URL", "NAVIFY_USER", "NAVIFY_PASS"].map(std::env::var)
        {
            app.login.busy = true;
            Some(login(url, user, pass))
        } else {
            app.show()
        };
        let rest = loaded.rest.and_then(|rest| {
            let s = app.session.as_ref()?;
            if rest.as_ref().is_some_and(HashMap::is_empty) {
                return None;
            }
            let (id, has) = (
                s.server.id.clone(),
                (
                    app.pages.cache.contains_key("home"),
                    app.pages.cache.contains_key("lib"),
                ),
            );
            let load = move || match rest {
                Some(raw) => decode_pages(raw),
                None => load_rest_pages(&id, has.0, has.1),
            };
            let run = reply(s.guard(), move |a| {
                a.perform(off(load), |a, pages| {
                    for (k, v) in pages {
                        a.pages.cache.entry(k).or_insert(v);
                    }
                    None
                })
            });
            Some(later(0.09, run))
        });
        #[cfg(target_os = "linux")]
        let system_fonts = {
            static LOADED: AtomicBool = AtomicBool::new(false);
            (!LOADED.swap(true, Relaxed)).then(|| {
                later(
                    0.15,
                    task(|_| {
                        Some(Task::perform(off(load_system_fonts), |ok| {
                            either(ok, act(|_| crate::theme::trim_shaped()), Message::Noop)
                        }))
                    }),
                )
            })
        };
        #[cfg(not(target_os = "linux"))]
        let system_fonts: Effect = None;
        let prune = later(2.0, task(|a| a.cache_size(Some(300 << 20))));
        (
            app,
            batch![
                loaded.slow_covers,
                prune,
                player,
                rest,
                system_fonts,
                open,
                start
            ]
            .expect("boot"),
        )
    }

    pub(crate) fn toast(&mut self, text: &str) -> Task<Message> {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast = Some((seq, text.to_string()));
        later(3.0, act(move |a| drop(a.toast.take_if(|t| t.0 == seq))))
    }

    fn warn(&mut self, error: String, prefix: &str) -> Effect {
        (self.pages.last_warning.as_ref() != Some(&error)).then_some(())?;
        let text = format!("{prefix}{error}");
        self.pages.last_warning = Some(error);
        Some(self.toast(&text))
    }

    pub(crate) fn persist(&mut self) -> Task<Message> {
        self.cfg.settings.shuffle = self.queue.shuffled();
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
        let rg = changed!(replaygain, preamp_db, fallback_db, rg_clip);
        let gain = rg || changed!(transcode_format, transcode_max_bitrate);
        let scrobble = changed!(scrobble, scrobble_by_time, scrobble_pct, scrobble_secs);
        let (layout, lyrics) = (changed!(disc_grid, zoom), changed!(lyrics_search));
        if old.queue_sync && !new.queue_sync {
            self.saving.cancel();
        }
        if let Some(player) = &self.player {
            if changed!(device) {
                player.set_device(&new.device);
            }
            if gain && let Some(song) = self.current_song() {
                player.set_gain(self.gain(song));
                self.queue_next_refresh();
            }
        }
        let (id, size) = (self.window.id, self.view_size().into());
        let a = id.filter(|_| layout);
        let a = a.and_then(|id| self.apply_resize(id, size, false));
        let b = scrobble.then(|| self.listen(self.playing)).flatten();
        let c = lyrics.then(|| self.load_lyrics()).flatten();
        batch![a, b, c, self.persist()].expect("settings")
    }

    pub(crate) fn panel_changed(&mut self) -> Effect {
        self.queue_drag = None;
        let need = self.panel == panel::ADD || self.panel == panel::QUEUE && self.recent_tab;
        let load = (self.native() && need).then(|| self.request("songs:recent", 0));
        batch![load.flatten(), self.scroll_side()]
    }

    pub(crate) fn clear_cache(&mut self) -> Task<Message> {
        use std::io::ErrorKind::{DirectoryNotEmpty, NotFound};
        self.prefetch = None;
        *covers::COLORS.lock().expect("color lock") = Default::default();
        let old = take(&mut self.covers);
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
        let (had_art, task) = (self.os.art.is_some(), self.handle(m));
        let sel = self.selection.at.as_ref();
        let last = self.selection.rows.last().copied().unwrap_or(0);
        let grid = self.cfg.settings.disc_grid && self.route.starts_with("discography:");
        let drop_sel = sel.is_some_and(|(s, _)| {
            let s_off = s.starts_with("search") && self.search.tab != SONGS_TAB;
            s_off && self.menu.is_none() || last >= self.shown_rows(s)
        });
        if drop_sel || grid {
            self.selection.clear();
        }
        let trim = self.trim_cache();
        self.update_playlist_view();
        let (warm, awake) = (self.warm_track(), self.playing && self.cfg.settings.awake);
        if replace(&mut self.awake, awake) != awake {
            let power = self
                .power
                .get_or_insert_with(|| crate::power::spawn(CH.0.clone()));
            if power.send(awake).is_err() {
                self.power = None;
            }
        }
        if let Some(player) = &self.player {
            player.set_volume(either(self.muted, 0.0, self.cfg.settings.volume));
            player.set_crossfade(self.cfg.settings.crossfade_secs);
        }
        let (media, side) = (self.update_media(had_art), self.side());
        let about = (replace(&mut self.side_shown, side) != side).then(|| self.about());
        Task::batch([task, trim, warm, media, about].into_iter().flatten())
    }

    fn confirm_hold(&mut self, m: Message) -> Result<Message, Effect> {
        use Message::*;
        let s = &self.cfg.settings;
        let modal = match &m {
            _ if self.confirmed => return Ok(m),
            AddToPlaylist(id, ids) => {
                let ids: HashSet<_> = ids.iter().collect();
                let p = self.playlist_ids(id);
                let dup = p.is_some_and(|mut p| p.any(|id| ids.contains(id)));
                dup.then(|| (id.clone(), modal::DUPLICATE))
            }
            _ if !s.confirm_queue || self.queue.is_empty() => None,
            Play(..) | PlayFrom(_, 4, _) => Some((Arc::from(""), modal::REPLACE_QUEUE)),
            PlayFrom(key, mode @ 0..=1, row) => {
                let songs = row.and_then(|r| Some((self.songs_of(key)?.0, r)));
                let ok = songs.is_none_or(|(s, r)| s.get(r).is_some_and(|s| !s.is_dir));
                let rep = (*mode == 1 || s.play_mode < 2) && *key != self.source.page && ok;
                rep.then(|| (Arc::from(""), modal::REPLACE_QUEUE))
            }
            _ => None,
        };
        let Some(modal) = modal else { return Ok(m) };
        let held = match m {
            PlayFrom(key, 0, Some(row))
                if let Some((songs, ..)) = self.songs_of(&key)
                    && let Some(song) = songs.get(row) =>
            {
                let id = song.id.clone();
                let copies = || songs.iter().take(row).filter(|s| s.id == id).count();
                let copy = key.starts_with("playlist:").then(copies);
                task(move |a| {
                    let (songs, ..) = a.songs_of(&key)?;
                    let row = if copy.is_none() && songs.get(row).is_some_and(|s| s.id == id) {
                        row
                    } else {
                        let mut matches = songs.iter().enumerate().filter(|(_, s)| s.id == id);
                        matches.nth(copy.unwrap_or_default())?.0
                    };
                    a.play_from(key.clone(), 0, Some(row))
                })
            }
            m => m,
        };
        (self.menu, self.modal, self.held_message) = (None, Some(modal), Some(held));
        self.search.quick = None;
        Err(Some(Focus::modal()))
    }

    pub(crate) fn handle(&mut self, m: Message) -> Effect {
        use Message::*;
        let m = match self.confirm_hold(m) {
            Ok(m) => m,
            Err(effect) => return effect,
        };
        match m {
            Hover(tag, on) => {
                if on {
                    self.hover = Some(tag.to_string());
                    if self.track_drag.is_some() {
                        let (x, y) = cursor();
                        self.move_track_drag(x, y);
                    }
                } else if self.hover.as_deref() == Some(&*tag) || self.hover.is_none() {
                    self.hover = tag.starts_with("lib:").then(|| "lib".into());
                }
                None
            }
            Do(f) => f(self),
            Noop => None,
            Confirm => {
                self.confirmed = true;
                let held = self.held_message.take().and_then(|held| self.handle(held));
                (self.confirmed, self.modal) = (false, None);
                held
            }

            Nav(route) => self.nav(route),
            Back | Forward => {
                let step = either(matches!(m, Back), -1, 1);
                self.history.at = self.history.step(step).filter(|_| self.modal.is_none())?;
                self.show()
            }
            Panel(_) if !self.side_room() => {
                Some(self.toast("The window is too narrow for this panel."))
            }
            Panel(panel) => {
                self.queue_y = Default::default();
                self.panel = either(self.panel == panel && !self.full, 0, panel);
                self.search.songs.take_if(|_| self.panel != panel::ADD);
                let devices = (self.panel == panel::DEVICES).then(scan_devices);
                let find = (self.panel == panel::ADD).then(|| op::focus("pladd"));
                batch![self.set_full(false), self.panel_changed(), devices, find]
            }

            Play(songs, i, source, at) => {
                let source = Source::new(source, "");
                self.start(songs.into(), source, Some(i), self.queue.shuffled(), at)
            }
            PlayFrom(key, mode, row) => self.play_from(key, mode, row),
            Toggle => self.toggle(),
            Prev => {
                let track = self.current_song().is_some_and(|s| s.url.is_empty());
                match self.queue.index.checked_sub(1) {
                    Some(i) if !track || self.pos() <= 3.0 => self.play_index(i, 0.0),
                    _ => self.seek(0.0),
                }
            }
            Next => self.go_on(true, true),
            Volume(volume) => {
                (self.cfg.settings.volume, self.muted) = (volume, false);
                self.loud = either(volume > 0.0, volume, self.loud);
                None
            }
            Step(true, steps) => {
                let volume = self.cfg.settings.volume + steps * self.cfg.settings.vol_step / 100.0;
                self.handle(Volume(volume.clamp(0.0, 1.0)))
            }
            Step(false, n) => self.seek(self.pos() + n * self.cfg.settings.seek_secs),

            AddToPlaylist(id, ids) => self.add_to_playlist(id, ids),
            MenuClose => {
                if self.track_drag.take().is_some() {
                    return None;
                }
                if self.menu.is_none() && self.modal.is_none() && self.recording.is_none() {
                    if self.full {
                        return self.set_full(false);
                    }
                    self.selection.clear();
                    (self.search.page, self.search.library, self.search.songs) = (None, None, None);
                }
                (self.menu, self.modal, self.recording) = (None, None, None);
                (self.held_message, self.search.quick) = (None, None);
                None
            }
            LogOut => self.log_out(),
        }
    }

    pub fn view(&self, _: iced::window::Id) -> iced::Element<'_, Message> {
        self.covers.frame.borrow_mut().clear();
        let body = crate::view::view(self);
        #[cfg(target_os = "linux")]
        let body = iced::widget::themer(Some(iced::Theme::Dark), body);
        let new_covers = *self.covers.frame.borrow() != self.covers.shown;
        let changed = new_covers || (self.covers.wait && self.covers.disk_reads == 0);
        let load = !self.hidden && !self.window.resizing && self.session.is_some() && changed;
        let mode = crate::view::Mode::Root(
            self.cfg.settings.smooth,
            crate::pages::lyric_line(self),
            load,
        );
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
        use iced::{Event, Subscription, window::Event as W};
        let input = listen_with(|event, status, id| match event {
            Event::Window(
                e @ (W::Focused
                | W::Unfocused
                | W::CloseRequested
                | W::Opened { .. }
                | W::Resized(_)
                | W::Rescaled(_)),
            ) => Some(task(move |a| {
                (a.window.id == Some(id)).then(|| a.window_event(id, e.clone()))?
            })),
            Event::Keyboard(e) => key_event(e, status),
            Event::Mouse(ButtonPressed(Button::Back)) => Some(Message::Back),
            Event::Mouse(ButtonPressed(Button::Forward)) => Some(Message::Forward),
            _ => None,
        });
        let messages = Subscription::run(|| {
            let mut rx = CH.1.lock().expect("ch").take().expect("one");
            iced::futures::stream::poll_fn(move |cx| rx.poll_recv(cx))
        });
        let dragging =
            self.drag.is_some() || self.queue_drag.is_some() || self.track_drag.is_some();
        let drag = dragging.then(|| {
            listen_with(|e, _, _| match e {
                Event::Mouse(CursorMoved { position: p }) => Some(act(move |a| {
                    a.drag_divider(p.x);
                    a.move_track_drag(p.x, p.y);
                })),
                Event::Mouse(ButtonReleased(Button::Left)) => Some(task(|a| {
                    let d = a.drag.take().map(|_| a.persist());
                    batch![d, a.drop_queue_row(), a.drop_track()]
                })),
                _ => None,
            })
        });
        let lyrics = self.route == "lyrics" || self.side() == panel::PLAYING;
        let visible = self.playing && !self.hidden && !self.full && lyrics;
        let tick = visible.then(|| crate::pages::lyric_wait(self)).flatten();
        let tick = tick.map(|ms| {
            let step = (ms.saturating_add(125) / 250 * 250).max(250) | (ms & 1);
            let every = iced::time::every(Duration::from_millis(step));
            every.map(|_| act(|a| a.position = a.pos()))
        });
        let subs = [Some(input), Some(messages), drag, tick];
        Subscription::batch(subs.into_iter().flatten())
    }
}
