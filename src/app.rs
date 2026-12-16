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

pub const PAGE: usize = 100;
const STALE: Duration = Duration::from_secs(300);
const KEEP: usize = 64;
const INDEX_VERSION: u32 = 5;
const COVER_CAP: usize = 8 * 1024 * 1024;
const SIZES: [u32; 4] = [128, 192, 300, 640];
pub const ICON: &[u8] = include_bytes!("../assets/icons/hicolor/256x256/apps/navify.png");

pub type Home = [Vec<Album>; 4];

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Lib {
    pub playlists: Vec<Playlist>,
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub songs: Arc<Vec<Song>>,
    #[serde(skip)]
    pub duration: OnceLock<f32>,
    pub seen: Vec<(usize, Box<str>)>,
}

pub(crate) struct Catalog {
    pub(crate) data: Arc<Trio>,
    scan: String,
    hay: crate::api::Hay,
    album_ids: Vec<u32>,
    by_album: Vec<u32>,
    orders: RefCell<HashMap<String, Arc<Vec<u32>>>>,
    ids: Vec<u32>,
    has_dirs: bool,
    likes: Option<[HashSet<Id>; 3]>,
}

impl Catalog {
    fn new(scan: String, data: Trio) -> Self {
        let hay = crate::api::hay(&data);
        let (albums, songs) = (&data.1, &data.2);
        let has_dirs = songs.iter().any(|s| s.is_dir);
        let mut ids = range(songs.len());
        ids.sort_unstable_by_key(|&i| (&songs[i as usize].id, i));
        let mut album_ids = range(albums.len());
        album_ids.sort_unstable_by_key(|&i| (&albums[i as usize].id, i));
        let mut by_album = range(songs.len());
        by_album.sort_unstable_by_key(|&i| {
            let s = &songs[i as usize];
            (&s.album_id, s.disc, s.track, i)
        });
        Self {
            data: Arc::new(data),
            scan,
            hay,
            album_ids,
            by_album,
            orders: Default::default(),
            ids,
            has_dirs,
            likes: None,
        }
    }

    fn order(&self, key: &str) -> Option<Arc<Vec<u32>>> {
        let cached = self.orders.borrow().get(key).cloned();
        if cached.is_some() {
            return cached;
        }
        let v = Arc::new(self.make_order(key)?);
        self.orders.borrow_mut().insert(key.into(), v.clone());
        Some(v)
    }

    fn copy_order(&self, key: &str) -> Vec<u32> {
        self.order(key).expect("catalog order").as_ref().clone()
    }

    fn make_order(&self, key: &str) -> Option<Vec<u32>> {
        use std::cmp::Reverse;
        use std::hash::BuildHasher;
        let (artists, albums, songs) = (&self.data.0, &self.data.1, &self.data.2);
        Some(match key {
            "songs:name" => low_order(songs, range(songs.len()), |s| &s.title, |_| ()),
            "songs:album" => low_order(
                songs,
                range(songs.len()),
                |s| &s.album,
                |s| (s.disc, s.track),
            ),
            "songs:artist" => {
                low_order(songs, self.copy_order("songs:album"), |s| &s.artist, |_| ())
            }
            "songs:year" => ordered(songs, self.copy_order("songs:album"), |s| s.year),
            "songs:newest" => ordered(songs, range(songs.len()), |s| Reverse(&s.created)),
            "songs:random" => cached_order(songs, |s| SEED.hash_one(&s.id)),
            "albums:newest" => ordered(albums, range(albums.len()), |a| Reverse(&a.created)),
            "albums:name" => low_order(albums, range(albums.len()), |a| &a.name, |_| ()),
            "albums:artist" => low_order(albums, range(albums.len()), |a| &a.artist, |a| a.year),
            "albums:year" => ordered(albums, self.copy_order("albums:name"), |a| a.year),
            "albums:random" => cached_order(albums, |a| SEED.hash_one(&a.id)),
            "artists" => low_order(artists, range(artists.len()), |a| &a.name, |_| ()),
            _ => return None,
        })
    }

    fn song(&self, id: &str) -> Option<&Song> {
        by_id(&self.data.2, &self.ids, id, |s| &s.id)
    }

    fn album(&self, id: &str) -> Option<&Album> {
        by_id(&self.data.1, &self.album_ids, id, |a| &a.id)
    }

    fn releases(&self, id: &str) -> Vec<Album> {
        let mut v: Vec<_> = self.data.1.iter().filter(|a| a.by(id)).cloned().collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.year));
        releases(&mut v);
        v
    }
}

fn range(n: usize) -> Vec<u32> {
    (0..u32::try_from(n).expect("catalog size")).collect()
}

fn ordered<'a, T, K: Ord>(rows: &'a [T], start: Vec<u32>, key: impl Fn(&'a T) -> K) -> Vec<u32> {
    let mut v = start;
    v.sort_by_key(|&i| key(&rows[i as usize]));
    v
}

fn cached_order<T, K: Ord>(rows: &[T], key: impl Fn(&T) -> K) -> Vec<u32> {
    let mut v = range(rows.len());
    v.sort_by_cached_key(|&i| key(&rows[i as usize]));
    v
}

fn low_order<T, E: Ord>(
    rows: &[T],
    start: Vec<u32>,
    field: impl Fn(&T) -> &str,
    extra: impl Fn(&T) -> E,
) -> Vec<u32> {
    let mut text = Vec::new();
    let mut ends = Vec::with_capacity(rows.len() + 1);
    ends.push(0u32);
    for x in rows {
        let s = field(x);
        if s.is_ascii() {
            let at = text.len();
            text.extend_from_slice(s.as_bytes());
            text[at..].make_ascii_lowercase();
        } else {
            text.extend_from_slice(s.to_lowercase().as_bytes());
        }
        ends.push(u32::try_from(text.len()).expect("catalog key size"));
    }
    let part = |i: u32| &text[ends[i as usize] as usize..ends[i as usize + 1] as usize];
    let mut v = start;
    v.sort_by(|&a, &b| {
        let (x, y) = (&rows[a as usize], &rows[b as usize]);
        (part(a), extra(x)).cmp(&(part(b), extra(y)))
    });
    v
}

fn by_id<'a, T>(rows: &'a [T], ids: &[u32], id: &str, key: impl Fn(&T) -> &str) -> Option<&'a T> {
    let i = ids.partition_point(|&n| key(&rows[n as usize]) <= id);
    let row = &rows[*ids.get(i.checked_sub(1)?)? as usize];
    (key(row) == id).then_some(row)
}

fn releases(albums: &mut [Album]) {
    albums.sort_by_cached_key(|a| {
        std::cmp::Reverse(a.release_date.to_string().max(format!("{:04}", a.year)))
    });
}

pub(crate) fn contains(text: &str, lower: &str) -> bool {
    if lower.is_empty() {
        return true;
    }
    if !text.is_ascii() || lower.len() > 32 {
        return text.to_lowercase().contains(lower);
    }
    text.as_bytes()
        .windows(lower.len())
        .any(|v| v.eq_ignore_ascii_case(lower.as_bytes()))
}

fn indexed(key: &str) -> bool {
    let (kind, sort) = key.split_once(':').unwrap_or((key, ""));
    match kind {
        "songs" | "albums" => !matches!(sort, "recent" | "frequent" | "rating"),
        "artists" | "genres" | "genre" | "artist" | "top" | "appears" | "playlist" => true,
        "search" => !sort.is_empty(),
        _ => false,
    }
}

type Page<T> = (Vec<T>, usize);
pub type AnyData = Arc<dyn Any + Send + Sync>;
pub(crate) type DiscHeaders = (bool, Vec<(usize, usize)>);
pub(crate) type PageIndex<K, T> = RefCell<Option<(Weak<dyn Any + Send + Sync>, K, Arc<T>)>>;
type Sidebar = (u8, u8, String, Vec<String>);
type Cache = HashMap<String, (Instant, AnyData)>;

fn unique<T: Clone + Send + Sync + 'static>(v: &mut AnyData) -> &mut T {
    if Arc::get_mut(v).is_none() {
        *v = Arc::new(v.downcast_ref::<T>().expect("page type").clone());
    }
    Arc::get_mut(v)
        .and_then(|x| x.downcast_mut::<T>())
        .expect("unique page")
}

fn merge<T: Clone + Send + Sync + 'static>(
    old: &mut AnyData,
    b: &Page<T>,
    off: usize,
    same: impl Fn((&T, &T)) -> bool,
) -> Option<AnyData> {
    let a = old.downcast_ref::<Page<T>>()?;
    let reuse = match off {
        0 => a.1 == b.1 && a.0.len() > b.0.len() && a.0.iter().zip(&b.0).all(same),
        _ => a.0.len() == off,
    };
    if !reuse {
        return None;
    }
    let a = unique::<Page<T>>(old);
    if off == 0 {
        a.0[..b.0.len()].clone_from_slice(&b.0);
    } else {
        a.0.extend_from_slice(&b.0);
    }
    a.1 = if b.0.is_empty() && off > 0 { off } else { b.1 };
    Some(old.clone())
}
type Decoded = (Color, image::Handle, usize);
type Slot = Option<(u64, image::Handle, usize)>;
pub(crate) struct Rows<'a, T>(pub &'a [T], pub Option<&'a [u32]>);

impl<'a, T> Rows<'a, T> {
    pub fn len(&self) -> usize {
        self.1.map_or(self.0.len(), <[u32]>::len)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn get(&self, i: usize) -> Option<&'a T> {
        self.0.get(match self.1 {
            Some(order) => *order.get(i)? as usize,
            None => i,
        })
    }
    pub fn at(&self, i: usize) -> &'a T {
        self.get(i).expect("row in view")
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &'a T> + '_ {
        (0..self.len()).map(|i| self.at(i))
    }
}

#[derive(Clone, Default)]
enum Tracks {
    #[default]
    Empty,
    Catalog(Arc<Trio>),
    Album(Arc<(Album, Vec<Song>)>),
    Playlist(Arc<(Playlist, Vec<Song>)>),
    Songs(Arc<Vec<Song>>),
    Page(Arc<Page<Song>>),
}

impl AsRef<[Song]> for Tracks {
    fn as_ref(&self) -> &[Song] {
        match self {
            Self::Empty => &[],
            Self::Catalog(c) => &c.2,
            Self::Album(a) => &a.1,
            Self::Playlist(p) => &p.1,
            Self::Songs(s) => s,
            Self::Page(p) => &p.0,
        }
    }
}

#[derive(Clone, Default)]
pub struct Queue {
    base: Tracks,
    added: Arc<Vec<Song>>,
    order: Option<Arc<Vec<u32>>>,
}

impl From<Vec<Song>> for Queue {
    fn from(songs: Vec<Song>) -> Self {
        Self {
            base: Tracks::Songs(Arc::new(songs)),
            ..Default::default()
        }
    }
}

impl Queue {
    pub fn len(&self) -> usize {
        self.order
            .as_ref()
            .map_or_else(|| self.base.as_ref().len() + self.added.len(), |v| v.len())
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn order(&mut self) -> &mut Arc<Vec<u32>> {
        let n = self.len();
        self.order
            .get_or_insert_with(|| Arc::new((0..u32::try_from(n).expect("queue size")).collect()))
    }
    fn row(&self, i: usize) -> Option<usize> {
        match &self.order {
            Some(v) => v.get(i).map(|&n| n as usize),
            None => Some(i),
        }
    }
    pub fn get(&self, i: usize) -> Option<&Song> {
        let row = self.row(i)?;
        let base = self.base.as_ref();
        if row < base.len() {
            base.get(row)
        } else {
            self.added.get(row - base.len())
        }
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Song> + Clone {
        (0..self.len()).map(|i| &self[i])
    }
    fn insert(&mut self, at: usize, songs: Vec<Song>) {
        if self.is_empty() {
            *self = songs.into();
            return;
        }
        let start = self.base.as_ref().len() + self.added.len();
        let end = u32::try_from(start + songs.len()).expect("queue size");
        if at != self.len() || self.order.is_some() {
            Arc::make_mut(self.order()).splice(at..at, start as u32..end);
        }
        if self.added.is_empty() {
            self.added = Arc::new(songs);
        } else {
            Arc::make_mut(&mut self.added).extend(songs);
        }
    }
    fn remove(&mut self, at: usize) {
        let base = self.base.as_ref().len();
        let order = Arc::make_mut(self.order());
        let row = order.remove(at) as usize;
        if row < base {
            return;
        }
        let extra = Arc::make_mut(&mut self.added);
        extra.swap_remove(row - base);
        let old = base + extra.len();
        if row != old {
            let order = Arc::make_mut(self.order());
            *order
                .iter_mut()
                .find(|i| **i as usize == old)
                .expect("moved song") = row as u32;
        }
    }
    pub(crate) fn is_row(&self, at: usize, rows: &Rows<'_, Song>, n: usize) -> bool {
        let Some(song) = rows.get(n) else {
            return false;
        };
        if std::ptr::eq(rows.0, self.base.as_ref())
            && self.row(at).is_some_and(|i| i < rows.0.len())
        {
            return std::ptr::eq(song, &self[at]);
        }
        let same = |s: &&Song| s.id == song.id;
        rows.iter().take(n).filter(same).count() == self.iter().take(at).filter(same).count()
    }
}

impl std::ops::Index<usize> for Queue {
    type Output = Song;
    fn index(&self, i: usize) -> &Song {
        self.get(i).expect("queue index")
    }
}

type PlView = (String, Option<String>, u8, usize, Option<Arc<Vec<u32>>>);
type Lists = HashMap<Id, (String, Vec<Id>)>;
type Item = ((usize, Id), Option<u8>);
type Busy = HashMap<(usize, Id), (usize, Option<u8>, watch::Receiver<()>)>;
type EditResult = oneshot::Receiver<Result<(), String>>;
type Undo = Box<dyn FnOnce(&mut App) -> Task<Message> + Send>;
type Run = dyn Fn(&mut App) -> Task<Message> + Send + Sync;

macro_rules! pager {
    ($v:expr, $p:ident => $e:expr) => {
        ($v.downcast_ref::<Page<Album>>().and_then(|$p| $e))
            .or_else(|| $v.downcast_ref::<Page<Artist>>().and_then(|$p| $e))
            .or_else(|| $v.downcast_ref::<Page<Song>>().and_then(|$p| $e))
    };
}

macro_rules! stored {
    ($key:expr, $m:ident) => {
        match $key.split_once(':').map_or($key.as_str(), |p| p.0) {
            "home" => $m!(Home),
            "lib" => $m!(Lib),
            "album" => $m!((Album, Vec<Song>)),
            "playlist" => $m!((Playlist, Vec<Song>)),
            "artist" => $m!((Artist, Vec<Album>)),
            "top" => $m!(Vec<Song>),
            "info" => $m!(Info),
            "lists" => $m!(Lists),
            _ => None,
        }
    };
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Snapshot<T> {
    server: String,
    #[serde(default)]
    v: u32,
    #[serde(default)]
    scan: String,
    data: T,
}

fn cached<T: serde::de::DeserializeOwned>(name: &str, server: &str) -> Option<Snapshot<T>> {
    use std::io::Read;
    let file = std::fs::File::open(crate::api::cache_dir(name)).ok()?;
    let mut raw = Vec::new();
    flate2::read::DeflateDecoder::new(file)
        .read_to_end(&mut raw)
        .ok()?;
    let s: Snapshot<T> = serde_json::from_slice(&raw).ok()?;
    (s.server == server).then_some(s)
}

fn save_cache<T: serde::Serialize + Send + 'static>(
    name: &'static str,
    last: &'static Mutex<u64>,
    snapshot: Snapshot<T>,
) -> Task<Message> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Relaxed);
    blocking(
        "Could not save the cache. ",
        move || -> anyhow::Result<()> {
            use flate2::{Compression, write::DeflateEncoder};
            let mut z = DeflateEncoder::new(Vec::new(), Compression::default());
            let mut w = std::io::BufWriter::with_capacity(64 * 1024, &mut z);
            serde_json::to_writer(&mut w, &snapshot)?;
            drop(snapshot);
            std::io::Write::flush(&mut w)?;
            drop(w);
            let bytes = z.finish()?;
            if name == "index" {
                crate::api::trim();
            }
            let mut last = last.lock().expect("cache save lock");
            if n <= *last {
                return Ok(());
            }
            config::write(&crate::api::cache_dir(name), &bytes, false)?;
            *last = n;
            Ok(())
        },
    )
}

struct Pages(Cache);

impl serde::Serialize for Pages {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut all: Vec<_> = self.0.iter().collect();
        all.sort_unstable_by_key(|(k, (t, _))| {
            (
                !matches!(k.as_str(), "home" | "lib" | "lists"),
                std::cmp::Reverse(*t),
            )
        });
        let mut map = s.serialize_map(None)?;
        let mut saved = 0;
        for (k, (_, d)) in all {
            macro_rules! ser {
                ($t:ty) => {
                    d.downcast_ref::<$t>().map(|v| map.serialize_entry(k, v))
                };
            }
            if let Some(result) = stored!(k, ser) {
                result?;
                saved += 1;
                if saved == 40 {
                    break;
                }
            }
        }
        map.end()
    }
}

fn load_data(server: &str) -> Cache {
    type RawPages = HashMap<String, Box<serde_json::value::RawValue>>;
    let Some(pages) = cached::<RawPages>("data", server) else {
        return HashMap::new();
    };
    let now = Instant::now();
    let all = pages.data.into_iter().filter_map(|(k, v)| {
        macro_rules! de {
            ($t:ty) => {
                serde_json::from_str::<$t>(v.get())
                    .ok()
                    .map(|x| Arc::new(x) as AnyData)
            };
        }
        let mut d = stored!(k, de)?;
        drop(v);
        let page = Arc::get_mut(&mut d).expect("new cache entry");
        if let Some(lib) = page.downcast_mut::<Lib>() {
            Arc::make_mut(&mut lib.songs).shrink_to_fit();
        } else if let Some((_, songs)) = page.downcast_mut::<(Playlist, Vec<Song>)>() {
            songs.shrink_to_fit();
        } else if let Some((_, songs)) = page.downcast_mut::<(Album, Vec<Song>)>() {
            songs.shrink_to_fit();
        } else if let Some((_, albums)) = page.downcast_mut::<(Artist, Vec<Album>)>() {
            albums.shrink_to_fit();
            releases(albums);
        }
        Some((k, (now, d)))
    });
    crate::api::POOL.sync_scope(Default::default(), || all.collect())
}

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

fn bare(id: &str) -> &str {
    id.split_once('#').map_or(id, |x| x.0)
}

fn superseded(id: &str, current: Option<&String>) -> bool {
    id.contains('#') && current.is_some_and(|k| k.contains('#') && *k != id)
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

#[derive(Debug, Default)]
pub struct Covers {
    map: HashMap<String, (String, [Slot; 4], Color)>,
    pub bytes: usize,
    tick: u64,
    want: HashSet<(String, u32)>,
    failed: HashSet<String>,
    pub wait: bool,
    disk: usize,
    frame: RefCell<Vec<(String, u32)>>,
    shown: Vec<(String, u32)>,
    visible: Arc<Mutex<HashMap<String, String>>>,
    used: Cell<usize>,
}

fn slot(size: u32) -> usize {
    let i = SIZES.iter().position(|s| *s == size);
    i.unwrap_or_else(|| panic!("cover size {size} is not a bucket"))
}

fn cover_sizes(size: u32) -> impl Iterator<Item = u32> {
    let i = slot(size);
    SIZES[i..].iter().chain(SIZES[..i].iter().rev()).copied()
}

impl Covers {
    pub(crate) fn loading(&self) -> bool {
        let missing = |(id, size): &(String, u32)| self.get(id, *size).is_none();
        self.disk > 0 || self.frame.borrow()[..self.used.get()].iter().any(missing)
    }

    pub fn get(&self, id: &str, size: u32) -> Option<image::Handle> {
        let (_, e, _) = self.map.get(bare(id))?;
        e.iter()
            .zip(SIZES)
            .filter_map(|(slot, z)| Some((z.abs_diff(size), &slot.as_ref()?.1)))
            .min_by_key(|x| x.0)
            .map(|x| x.1.clone())
    }

    pub fn color(&self, id: &str) -> Option<Color> {
        self.map.get(bare(id)).map(|x| x.2)
    }
    pub fn insert(&mut self, id: String, size: u32, (c, h, n): Decoded) {
        let (id, hash) = id.split_once('#').unwrap_or((&id, ""));
        self.tick += 1;
        let (old_hash, e, color) = self
            .map
            .entry(id.to_string())
            .or_insert_with(|| (String::new(), Default::default(), c));
        *color = c;
        if !hash.is_empty() && old_hash != hash {
            let freed = e.iter_mut().filter_map(Option::take);
            self.bytes -= freed.map(|s| s.2).sum::<usize>();
            *old_hash = hash.to_string();
        }
        let old = e[slot(size)].replace((self.tick, h, n));
        self.bytes = self.bytes + n - old.map_or(0, |o| o.2);
        while self.bytes > COVER_CAP {
            let hidden = |id: &str| self.shown.iter().all(|(k, _)| bare(k) != id);
            let all = self.map.iter().filter(|(id, _)| hidden(id));
            let all =
                all.flat_map(|(id, (_, e, _))| e.iter().enumerate().map(move |(j, s)| (s, id, j)));
            let all = all.filter_map(|(s, id, j)| Some((s.as_ref()?.0, id, j)));
            let Some((_, id, j)) = all.min() else {
                break;
            };
            let id = id.clone();
            let (_, e, _) = self.map.get_mut(&id).expect("the cover is cached");
            self.bytes -= e[j].take().expect("the slot is full").2;
            if e.iter().all(Option::is_none) {
                self.map.remove(&id);
            }
        }
    }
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

    pub(crate) fn page(&self, key: &str) -> Option<&AnyData> {
        self.cache
            .get(key)
            .map(|x| &x.1)
            .or_else(|| self.seeds.get(key))
    }

    pub fn data<T: 'static>(&self, key: &str) -> Option<&T> {
        self.page(key)?.downcast_ref()
    }

    pub(crate) fn page_index<K, T>(
        page: &AnyData,
        slot: &PageIndex<K, T>,
        matches: impl FnOnce(&K) -> bool,
        build: impl FnOnce() -> (K, T),
    ) -> Arc<T> {
        let page = Arc::downgrade(page);
        let mut saved = slot.borrow_mut();
        if let Some((old, options, index)) = saved.as_ref()
            && old.ptr_eq(&page)
            && matches(options)
        {
            return index.clone();
        }
        let (args, value) = build();
        let index = Arc::new(value);
        *saved = Some((page, args, index.clone()));
        index
    }

    pub(crate) fn disc_headers(&self, key: &str) -> Option<Arc<DiscHeaders>> {
        if !key.starts_with("album:") {
            return None;
        }
        let page = self.page(key)?;
        let songs = &page.downcast_ref::<(Album, Vec<Song>)>()?.1;
        Some(Self::page_index(
            page,
            &self.headers,
            |_| true,
            || {
                let mut headers = Vec::new();
                let mut tagged = true;
                for (i, song) in songs.iter().enumerate() {
                    tagged &= song.track > 0;
                    if i > 0 && songs[i - 1].disc != song.disc {
                        if headers.is_empty() {
                            headers.push((0, 0));
                        }
                        headers.push((i + headers.len(), i));
                    }
                }
                ((), (tagged, headers))
            },
        ))
    }

    pub fn playlist(&self, id: &str) -> Option<&Playlist> {
        let lib = self.data::<Lib>("lib");
        let p = lib.and_then(|l| l.playlists.iter().find(|p| p.id.as_ref() == id));
        let key = format!("playlist:{id}");
        p.or_else(|| Some(&self.data::<(Playlist, Vec<Song>)>(&key)?.0))
    }

    pub fn owns(&self, p: &Playlist) -> bool {
        p.owner.is_empty()
            || self
                .session
                .as_ref()
                .is_some_and(|s| s.server.user == p.owner)
    }

    pub(crate) fn edits(&self, p: &Playlist) -> bool {
        self.owns(p) && p.rules.is_null()
    }

    pub(crate) fn mine_pl(&self, key: &str) -> bool {
        key.strip_prefix("playlist:")
            .and_then(|id| self.playlist(id))
            .is_some_and(|p| self.edits(p))
    }

    pub(crate) fn star_state(&self, kind: usize, id: &str) -> Option<bool> {
        self.other_stars
            .get(kind)
            .unwrap_or(&self.starred)
            .get(id)
            .copied()
            .or_else(|| Some(self.catalog.as_ref()?.likes.as_ref()?[kind].contains(id)))
    }

    pub fn is_starred(&self, id: &str, server: bool) -> bool {
        self.star_state(2, id).unwrap_or(server)
    }

    pub fn scroll(&self) -> (f32, f32) {
        let h = self.view_size().1 - 152.0;
        self.scrolls.get(&self.route).copied().unwrap_or((0.0, h))
    }

    pub fn scale(&self) -> f32 {
        self.cfg.settings.zoom
    }

    pub fn bucket(&self, px: f32) -> u32 {
        let need = px * self.scale();
        SIZES.into_iter().find(|&s| s as f32 >= need).unwrap_or(640)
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

    pub(crate) fn songs_of(&self, key: &str) -> Option<(Rows<'_, Song>, &str)> {
        if key == "liked" {
            return Some((Rows(&self.data::<Lib>("lib")?.songs, None), "Liked Songs"));
        }
        if let Some(id) = key.strip_prefix("artist:") {
            let top = self.data::<Vec<Song>>(&format!("top:{id}"))?;
            return Some((Rows(top, None), &self.find_artist(id)?.name));
        }
        if key.split(':').next() == Some("songs") {
            return Some((self.listed(key, |t| &t.2)?, "Songs"));
        }
        let (s, name) = song_list(&self.cache.get(key)?.1)?;
        Some((Rows(s, self.pl_rows(key).map(|v| v.as_slice())), name))
    }

    pub(crate) fn listed<T: 'static>(
        &self,
        key: &str,
        all: fn(&Trio) -> &Vec<T>,
    ) -> Option<Rows<'_, T>> {
        match self.data::<Vec<u32>>(key) {
            Some(order) => Some(Rows(all(&self.catalog.as_ref()?.data), Some(order))),
            None => Some(Rows(&self.data::<Page<T>>(key)?.0, None)),
        }
    }

    fn pl_rows(&self, key: &str) -> Option<&Arc<Vec<u32>>> {
        self.pl_view.4.as_ref().filter(|_| self.pl_view.0 == key)
    }

    fn partial(&self, key: &str) -> bool {
        self.data::<Page<Song>>(key)
            .is_some_and(|p| p.0.len() < p.1)
    }

    fn orig(&self, key: &str, i: usize) -> usize {
        self.pl_rows(key).map_or(i, |v| v[i] as usize)
    }

    fn pl_view_of(&self) -> Option<Vec<u32>> {
        let q = self.pl_find.as_deref().unwrap_or("").to_lowercase();
        if q.is_empty() && self.pl_sort == 0 {
            return None;
        }
        let songs = &self.data::<(Playlist, Vec<Song>)>(&self.route)?.1;
        let hit = |s: &Song| {
            q.is_empty()
                || [&*s.title, &s.artist, &s.album]
                    .iter()
                    .any(|f| contains(f, &q))
        };
        let song = |i: u32| &songs[i as usize];
        let all = 0..u32::try_from(songs.len()).expect("playlist size");
        let mut idx: Vec<_> = all.filter(|&i| hit(song(i))).collect();
        let low = |s: &str| s.to_lowercase();
        match self.pl_sort & 15 {
            1 => idx.sort_by_cached_key(|&n| low(&song(n).title)),
            2 => idx.sort_by_cached_key(|&n| low(&song(n).artist)),
            3 => idx.sort_by_cached_key(|&n| low(&song(n).album)),
            4 => idx.sort_by_key(|&n| &song(n).created),
            5 => idx.sort_by_key(|&n| song(n).year),
            6 => idx.sort_by_key(|&n| (song(n).duration * 1000.0) as u32),
            _ => {}
        }
        if self.pl_sort & 16 != 0 {
            idx.reverse();
        }
        Some(idx)
    }

    fn edit<T: Clone + Send + Sync + 'static>(&mut self, key: &str, f: impl FnOnce(&mut T)) {
        if key == "lib" {
            self.sidebar.take();
        }
        if self.pl_view.0 == key {
            self.pl_view.3 = 0;
        }
        if let Some((_, v)) = self.cache.get_mut(key)
            && v.is::<T>()
        {
            f(unique::<T>(v));
        }
    }

    fn edit_pl(&mut self, id: &str, f: impl Fn(&mut Playlist)) {
        let mine = |p: &&mut Playlist| p.id.as_ref() == id;
        self.edit::<Lib>("lib", |l| l.playlists.iter_mut().filter(mine).for_each(f));
    }

    fn undo_pl(&self, pid: &str) -> Undo {
        let key = format!("playlist:{pid}");
        let page = self.cache.get(&key).cloned();
        let lists = self.data::<Lib>("lib").map(|l| &l.playlists);
        let at = lists.and_then(|l| l.iter().position(|p| *p.id == *pid));
        let row = lists.zip(at).map(|(l, i)| (i, l[i].clone()));
        Box::new(move |a| {
            a.edit::<Lib>("lib", |l| {
                if let Some((i, p)) = row {
                    l.playlists.retain(|x| x.id != p.id);
                    l.playlists.insert(i.min(l.playlists.len()), p);
                }
            });
            a.cache.extend(page.map(|p| (key.clone(), p)));
            a.stale.extend(["lib".into(), key.clone()]);
            let shown = (a.route == key).then(|| a.request(&key, 0));
            Task::batch([a.request("lib", 0)].into_iter().chain(shown))
        })
    }

    fn pl_change<F>(
        &mut self,
        pid: Id,
        undo: Undo,
        lost: bool,
        tries: u8,
        send: impl FnOnce(Session) -> F,
    ) -> Task<Message>
    where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let key = format!("playlist:{pid}");
        let old = self.playlist(&pid);
        let old = old.map_or(String::new(), |p| p.cover.to_string());
        let pending = self.pending.contains(&format!("{key}#0"));
        if pending {
            self.asked.insert(key.clone(), None);
        }
        let (prev, again, undo) = match self.dirty.remove(&key) {
            Some((rx, again, undo)) => (Some(rx), again, undo),
            None => (None, false, undo),
        };
        let (tx, rx) = oneshot::channel();
        let edit = (rx, lost || pending || again, undo);
        self.dirty.insert(key.clone(), edit);
        let send = |s| {
            let send = send(s);
            async move {
                let change = async {
                    if let Some(prev) = prev {
                        prev.await
                            .map_err(|_| "An earlier playlist change stopped.")??;
                    }
                    send.await.map_err(|e| e.to_string())
                };
                let _ = tx.send(change.await);
                Ok(())
            }
        };
        self.write(send, move |a, _: anyhow::Result<()>| {
            let Some((rx, ..)) = a.dirty.get_mut(&key) else {
                return Task::none();
            };
            let Ok(result) = rx.try_recv() else {
                return Task::none();
            };
            let (_, again, undo) = a.dirty.remove(&key).expect("the edit is pending");
            if let Err(e) = result {
                let note = a.toast(&format!("Could not change the playlist. {e}"));
                return Task::batch([undo(a), note]);
            }
            a.stale.extend(again.then(|| key.clone()));
            let page = again.then(|| a.request(&key, 0));
            Task::batch(page.into_iter().chain([a.pl_fresh(pid, old, tries)]))
        })
    }

    fn pl_send(&mut self, pid: Id, add: Vec<Id>, rm: Vec<usize>) -> Task<Message> {
        self.menu = None;
        let undo = self.undo_pl(&pid);
        let key = format!("playlist:{pid}");
        let cached = self
            .cache
            .get(&key)
            .is_some_and(|(_, p)| p.is::<(Playlist, Vec<Song>)>());
        let mut songs = Vec::new();
        let (mut count, mut duration) = (0usize, 0.0);
        if !add.is_empty() {
            if cached {
                songs.reserve_exact(add.len());
            }
            for s in self.find_songs(&add).flatten() {
                count += 1;
                duration += s.duration;
                if cached {
                    songs.push(s.clone());
                }
            }
        }
        let load = format!("{key}#0");
        let check = !rm.is_empty() && (self.stale.contains(&key) || self.pending.contains(&load));
        let page = self.data::<(Playlist, Vec<Song>)>(&key).filter(|_| check);
        let ids: Option<Vec<Id>> = page.map(|p| p.1.iter().map(|s| s.id.clone()).collect());
        let mut total = None;
        self.edit::<(Playlist, Vec<Song>)>(&key, |(p, v)| {
            if rm.is_empty() {
                if v.is_empty() {
                    *v = songs;
                } else {
                    v.extend(songs);
                }
            } else {
                let mut remove = rm.iter().copied().peekable();
                let mut n = 0;
                v.retain(|_| {
                    let keep = remove.next_if_eq(&n).is_none();
                    n += 1;
                    keep
                });
            }
            p.song_count = v.len() as u32;
            p.duration = v.iter().map(|s| s.duration).sum();
            total = Some((p.song_count, p.duration));
        });
        self.edit_pl(&pid, |p| {
            (p.song_count, p.duration) =
                total.unwrap_or_else(|| (p.song_count + count as u32, p.duration + duration));
        });
        let verb = if rm.is_empty() {
            "Added to"
        } else {
            "Removed from"
        };
        let name = self.playlist(&pid).map_or("", |p| &p.name);
        let done = format!("{verb} {name}.");
        self.edit::<Lists>("lists", |l| {
            l.remove(&pid);
        });
        let (id, lost) = (pid.clone(), count < add.len());
        let send = |s: Session| async move {
            if let Some(ids) = ids {
                let (_, now) = s.playlist(&id).await?;
                let same = now.iter().map(|s| &s.id).eq(&ids);
                anyhow::ensure!(same, "The playlist changed on the server.");
            }
            s.playlist_update(&id, None, None, None, &add, &rm).await
        };
        let sent = self.pl_change(pid, undo, lost, 3, send);
        Task::batch([sent, self.toast(&done)])
    }

    fn pl_fresh(&self, id: Id, old: String, n: u8) -> Task<Message> {
        fn hash(c: &str) -> &str {
            c.split_once('#').map_or("", |x| x.1)
        }
        let ok = move |a: &mut App, p: Vec<Playlist>| {
            let key = format!("playlist:{id}");
            let busy = a.dirty.contains_key(&key);
            let new = p.iter().find(|x| x.id == id && !busy);
            if let Some(p) = new {
                a.edit::<(Playlist, Vec<Song>)>(&key, |(x, _)| x.cover.clone_from(&p.cover));
                a.edit_pl(&id, |x| x.clone_from(p));
            }
            let same = busy || new.is_some_and(|p| hash(&p.cover) == hash(&old));
            let again = a.session.as_ref().filter(|_| n > 0 && same).cloned();
            Task::batch(again.map(|s| later(2.0, reply(s, move |a| a.pl_fresh(id, old, n - 1)))))
        };
        let load = |s: Session| async move { s.playlists().await };
        self.call(load, "Could not load the playlists.", ok)
    }

    fn find_songs<'a>(&'a self, ids: &'a [Id]) -> impl Iterator<Item = Option<&'a Song>> + 'a {
        let mut by: HashMap<&str, Option<&Song>> =
            ids.iter().map(|id| (id.as_ref(), None)).collect();
        let lists = self
            .cache
            .values()
            .filter_map(|(_, v)| song_list(v))
            .flat_map(|(s, _)| s);
        let liked = self
            .data::<Lib>("lib")
            .into_iter()
            .flat_map(|l| l.songs.iter());
        let single = ids.first().filter(|_| by.len() == 1);
        let mut left = by.len();
        let all = lists
            .chain(self.queue.iter())
            .chain(&self.recent)
            .chain(liked);
        for s in all {
            if left == 0 {
                break;
            }
            if single.is_some_and(|id| id.as_ref() != s.id.as_ref()) {
                continue;
            }
            if let Some(slot) = by.get_mut(s.id.as_ref())
                && slot.is_none()
            {
                *slot = Some(s);
                left -= 1;
            }
        }
        ids.iter()
            .map(move |id| by[id.as_ref()].or_else(|| self.catalog.as_ref()?.song(id)))
    }

    fn find_album(&self, id: &str) -> Option<Album> {
        let mut cached = self.cache.values().flat_map(|(_, v)| {
            let home = v.downcast_ref::<Home>().into_iter().flatten();
            let lists = [
                v.downcast_ref::<Page<Album>>().map(|p| &p.0[..]),
                v.downcast_ref::<Trio>().map(|r| &r.1[..]),
                v.downcast_ref::<(Artist, Vec<Album>)>().map(|x| &x.1[..]),
                v.downcast_ref::<Vec<Album>>().map(|x| &x[..]),
                v.downcast_ref::<Lib>().map(|l| &l.albums[..]),
                v.downcast_ref::<(Album, Vec<Song>)>()
                    .map(|x| std::slice::from_ref(&x.0)),
            ];
            lists
                .into_iter()
                .flatten()
                .chain(home.map(Vec::as_slice))
                .flatten()
        });
        cached
            .find(|a| a.id.as_ref() == id)
            .or_else(|| self.catalog.as_ref()?.album(id))
            .cloned()
    }

    pub fn find_artist(&self, id: &str) -> Option<&Artist> {
        let mut all = self.cache.values().flat_map(|(_, v)| {
            [
                v.downcast_ref::<Lib>().map(|l| &l.artists[..]),
                v.downcast_ref::<Page<Artist>>().map(|p| &p.0[..]),
                v.downcast_ref::<Trio>().map(|r| &r.0[..]),
                v.downcast_ref::<(Artist, Vec<Album>)>()
                    .map(|x| std::slice::from_ref(&x.0)),
                v.downcast_ref::<(Vec<Artist>, Vec<Song>)>()
                    .map(|x| &x.0[..]),
                v.downcast_ref::<Vec<Artist>>().map(|x| &x[..]),
                v.downcast_ref::<Info>().map(|x| &x.similar[..]),
            ]
            .into_iter()
            .flatten()
            .flatten()
        });
        all.clone()
            .find(|a| *a.id == *id && !a.music_brainz_id.is_empty())
            .or_else(|| all.find(|a| *a.id == *id))
            .or_else(|| self.catalog.as_ref()?.data.0.iter().find(|a| *a.id == *id))
    }

    fn star(
        &mut self,
        k: usize,
        ids: &[Id],
        on: bool,
        data: &mut Trio,
        positions: &mut Vec<usize>,
        undo: Option<&mut [bool]>,
    ) {
        fn apply<T>(
            rows: &mut Vec<T>,
            items: &mut Vec<T>,
            id: fn(&T) -> &str,
            front: bool,
            (ids, on, positions, undo): (&[Id], bool, &mut Vec<usize>, Option<&mut [bool]>),
        ) {
            let mut selected: HashMap<&str, usize> =
                ids.iter().enumerate().map(|(i, s)| (&**s, i)).collect();
            let Some(changed) = undo else {
                if !on {
                    rows.retain(|r| !selected.contains_key(id(r)));
                    return;
                }
                let mut kept = std::mem::take(rows).into_iter();
                rows.reserve_exact(kept.len() + items.len());
                for (at, item) in positions.drain(..).zip(items.drain(..)) {
                    if selected.contains_key(id(&item)) {
                        rows.extend(kept.by_ref().take(at.saturating_sub(rows.len())));
                        rows.push(item);
                    }
                }
                rows.extend(kept);
                return;
            };
            changed.fill(on);
            if on {
                for r in rows.iter() {
                    if let Some(i) = selected.remove(id(r)) {
                        changed[i] = false;
                    }
                }
                items.retain(|r| selected.contains_key(id(r)));
                if front {
                    items.reverse();
                    rows.splice(..0, std::mem::take(items));
                } else {
                    rows.append(items);
                }
            } else {
                let mut index = 0;
                items.extend(rows.extract_if(.., |r| {
                    let hit = selected.get(id(r));
                    if let Some(&i) = hit {
                        changed[i] = true;
                        positions.push(index);
                    }
                    index += 1;
                    hit.is_some()
                }));
            }
        }
        if ids.is_empty() {
            return;
        }
        let map = self.other_stars.get_mut(k).unwrap_or(&mut self.starred);
        map.extend(ids.iter().cloned().map(|id| (id, on)));
        self.edit::<Lib>("lib", |l| {
            l.seen.clear();
            let edit = (ids, on, positions, undo);
            match k {
                0 => apply(&mut l.artists, &mut data.0, |a| &a.id, false, edit),
                1 => apply(&mut l.albums, &mut data.1, |a| &a.id, false, edit),
                _ => {
                    l.duration.take();
                    let songs = Arc::make_mut(&mut l.songs);
                    apply(songs, &mut data.2, |s| &s.id, true, edit);
                }
            }
        });
    }

    pub fn current_song(&self) -> Option<&Song> {
        (self.index < self.queue.len()).then(|| &self.queue[self.real_at(self.index)])
    }

    pub fn real_at(&self, i: usize) -> usize {
        self.shuffle.as_ref().map_or(i, |o| {
            assert_eq!(o.len(), self.queue.len(), "shuffle covers the queue");
            o.get(i).map_or(i, |&x| x as usize)
        })
    }

    pub(crate) fn history(&mut self) -> Task<Message> {
        self.qmove = None;
        let native = self.session.as_ref().is_some_and(|s| s.server.native);
        let on = native && self.panel == 2 && self.recent_tab;
        Task::batch(on.then(|| self.request("songs:recent", 0)))
    }

    pub(crate) fn request(&mut self, key: &str, offset: usize) -> Task<Message> {
        let fresh = |(t, v): &(Instant, AnyData)| {
            t.elapsed() < STALE && (key.starts_with("banner:") || !v.is::<String>())
        };
        if offset == 0 && !self.stale.contains(key) && self.cache.get(key).is_some_and(fresh) {
            return Task::none();
        }
        if key == "lib" && self.writes > 0 {
            self.asked.insert(key.into(), None);
            return Task::none();
        }
        if let Some(edit) = self.dirty.get_mut(key) {
            edit.1 = true;
            return Task::none();
        }
        if offset == 0
            && indexed(key)
            && let Some(d) = self.local(key)
        {
            self.stale.remove(key);
            self.seeds.remove(key);
            self.cache.insert(key.into(), (Instant::now(), d));
            return Task::none();
        }
        if key == "home" && self.home_wait.is_some() {
            self.home_wait = Some(true);
            return Task::none();
        }
        let Some(s) = self.session.as_ref() else {
            return Task::none();
        };
        if !self.pending.insert(format!("{key}#{offset}")) {
            return Task::none();
        }
        if offset == 0
            && let Some(p) = key
                .strip_prefix("playlist:")
                .and_then(|id| self.playlist(id))
        {
            self.asked.insert(key.into(), Some(p.changed.clone()));
        }
        let old: Option<AnyData> = match key {
            "lib" => self.cache.get(key).map(|(_, v)| v.clone()),
            "home" => self.catalog.as_ref().map(|c| {
                let top = |key: &str| -> Vec<Album> {
                    c.order(key)
                        .expect("album order")
                        .iter()
                        .take(12)
                        .map(|&i| c.data.1[i as usize].clone())
                        .collect()
                };
                Arc::new([vec![], top("albums:newest"), vec![], top("albums:random")]) as AnyData
            }),
            _ => None,
        };
        let name = key
            .strip_prefix("top:")
            .filter(|_| !s.server.native)
            .and_then(|id| self.find_artist(id))
            .map(|a| a.name.clone());
        let (k, key) = (key.to_string(), key.to_string());
        let load = move |s| fetch(s, k, offset, old, name);
        self.ask(load, move |a, r| match r.as_ref().is_err_and(is_expired) {
            true => a.expired(key),
            false => a.handle(Message::Loaded(key, offset, r.map_err(|e| e.to_string()))),
        })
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

    fn save_later(&mut self) -> Task<Message> {
        let art = self
            .current_song()
            .map(|s| (self.cover_key(&s.cover).to_owned(), self.bucket(56.0)));
        let covers = self.want_covers(art.as_slice());
        if !self.cfg.settings.queue_sync {
            return covers;
        }
        self.save_dirty = true;
        self.save_seq += 1;
        let n = self.save_seq;
        let save = task(move |a| Task::batch((n == a.save_seq).then(|| a.save_queue())));
        let (wait, stop) = later(5.0, save).abortable();
        self.save_stop = Some(stop.abort_on_drop());
        Task::batch([covers, wait])
    }

    fn save_lock(&mut self) -> Arc<tokio::sync::Mutex<u64>> {
        let id = self.session.as_ref().map(|s| s.server.id.clone());
        let lock = self.save_locks.entry(id.unwrap_or_default());
        lock.or_default().clone()
    }

    fn save_queue(&mut self) -> Task<Message> {
        self.save_stop = None;
        if !self.cfg.settings.queue_sync || !self.loaded && !self.save_dirty {
            return Task::none();
        }
        self.save_seq += 1;
        let n = self.save_seq;
        let lock = self.save_lock();
        let queue = self.queue.clone();
        let index = self.real_at(self.index);
        let pos = (self.pos() * 1000.0).round() as u64;
        let save = move |s: Session| async move {
            let mut last = lock.lock().await;
            if n <= *last {
                return Ok(());
            }
            *last = n;
            if queue.iter().any(|s| !s.url.is_empty()) {
                return Ok(());
            }
            let ids = queue.iter().map(|s| &*s.id);
            s.save_queue_ids(ids, index, pos).await
        };
        self.call(save, "Could not save the play queue.", move |a, ()| {
            if a.save_seq == n {
                a.save_dirty = false;
            }
            Task::none()
        })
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

    fn sync_index(&mut self) -> Task<Message> {
        self.home_wait = None;
        let Some(s) = self.session.as_ref().filter(|s| s.server.native) else {
            return Task::none();
        };
        self.home_wait = Some(false);
        let id = s.server.id.clone();
        let disk = move || {
            let mut i =
                crate::api::POOL.sync_scope(Default::default(), || cached::<Trio>("index", &id))?;
            if i.v != INDEX_VERSION {
                return None;
            }
            i.data.0.shrink_to_fit();
            i.data.1.shrink_to_fit();
            i.data.2.shrink_to_fit();
            crate::api::trim();
            Some(Catalog::new(i.scan, i.data))
        };
        self.ask(
            |_| off(disk),
            |a, data| {
                let set = data.map(|catalog| {
                    a.catalog = Some(catalog);
                    a.refresh_pages(true)
                });
                let home = (a.home_wait.take() == Some(true)).then(|| a.request("home", 0));
                Task::batch(set.into_iter().chain(home).chain([a.index_check()]))
            },
        )
    }

    fn index_check(&mut self) -> Task<Message> {
        self.catalog_at = Some(Instant::now());
        let scan = self
            .catalog
            .as_ref()
            .map(|c| c.scan.clone())
            .unwrap_or_default();
        let check = move |s: Session| async move {
            let (now, t) = match scan.is_empty() {
                true => tokio::try_join!(s.scanned(), async { Ok(Some(s.everything().await?)) })?,
                false => (s.scanned().await?, None),
            };
            let Some(now) = now.filter(|now| scan.is_empty() || *now != scan) else {
                return Ok(None);
            };
            let t = match t {
                Some(t) => t,
                None => s.everything().await?,
            };
            Ok(Some(off(move || Catalog::new(now, t)).await))
        };
        let set = |a: &mut App, data: Option<Catalog>| {
            let set = data.map(|catalog| {
                a.catalog = Some(catalog);
                [a.refresh_pages(true), a.save_index()]
            });
            Task::batch(set.into_iter().flatten().chain([a.prefetch()]))
        };
        self.call(check, "Could not load the library index.", set)
    }

    fn save_index(&self) -> Task<Message> {
        let (Some(s), Some(catalog)) = (&self.session, &self.catalog) else {
            return Task::none();
        };
        static LAST: Mutex<u64> = Mutex::new(0);
        let index = Snapshot {
            server: s.server.id.clone(),
            v: INDEX_VERSION,
            scan: catalog.scan.clone(),
            data: catalog.data.clone(),
        };
        save_cache("index", &LAST, index)
    }

    fn refresh_pages(&mut self, replaced: bool) -> Task<Message> {
        let page = self.cache.get("lib").map(|(_, v)| v.clone());
        let lib = page.as_ref().and_then(|v| v.downcast_ref::<Lib>());
        if let (Some(l), Some(c)) = (lib, &mut self.catalog) {
            c.likes = Some([
                l.artists.iter().map(|x| x.id.clone()).collect(),
                l.albums.iter().map(|x| x.id.clone()).collect(),
                l.songs.iter().map(|x| x.id.clone()).collect(),
            ]);
        }
        self.cache.retain(|key, (_, data)| {
            if self.dirty.contains_key(key) {
                return true;
            }
            let Some(id) = key.strip_prefix("playlist:") else {
                return !replaced || !indexed(key);
            };
            let Some((old, _)) = data.downcast_ref::<(Playlist, Vec<Song>)>() else {
                return false;
            };
            let new = lib.and_then(|l| l.playlists.iter().find(|p| *p.id == *id));
            if replaced || new != Some(old) || old.changed.is_empty() || !old.rules.is_null() {
                self.stale.insert(key.clone());
            }
            replaced || new.is_some_and(|p| p.changed == old.changed)
        });
        let key = self.key_of(&self.route);
        let id = key.strip_prefix("artist:").map(String::from);
        let parts = id.map(|id| ["top", "appears"].map(|k| format!("{k}:{id}")));
        let finder = self
            .pl_more
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(|q| format!("search:{q}"));
        Task::batch(
            std::iter::once(key)
                .chain(parts.into_iter().flatten())
                .chain(finder)
                .map(|k| self.request(&k, 0)),
        )
    }

    pub fn cover_key<'a>(&'a self, id: &'a str) -> &'a str {
        self.catalog
            .as_ref()
            .and_then(|c| c.album(id))
            .map_or(id, |a| &*a.cover)
    }

    pub(crate) fn image(&self, id: &str, size: u32) -> Option<image::Handle> {
        let id = self.cover_key(id);
        if bare(id).rsplit(':').next().is_none_or(str::is_empty) {
            return None;
        }
        let n = self.covers.used.get();
        let mut frame = self.covers.frame.borrow_mut();
        if let Some((key, bucket)) = frame.get_mut(n) {
            if key != id {
                id.clone_into(key);
            }
            *bucket = size;
        } else {
            frame.push((id.into(), size));
        }
        self.covers.used.set(n + 1);
        self.covers.get(id, size)
    }

    fn prefetch(&self) -> Task<Message> {
        let Some((s, t)) = self
            .session
            .clone()
            .zip(self.catalog.as_ref().map(|c| c.data.clone()))
        else {
            return Task::none();
        };
        let run = async move {
            let s2 = s.clone();
            let miss = off(move || {
                let keys =
                    t.0.iter()
                        .map(|a| &a.cover)
                        .chain(t.1.iter().map(|a| &a.cover));
                keys.filter(|c| !c.is_empty())
                    .filter(|c| !s2.cover_file(c, 192).exists())
                    .cloned()
                    .collect::<Vec<_>>()
            });
            let miss = miss.await;
            let each = async |k: Arc<str>| drop(s.cover(&k, 192).await);
            iced::futures::StreamExt::for_each_concurrent(
                iced::futures::stream::iter(miss),
                6,
                each,
            )
            .await;
            crate::api::trim();
        };
        Task::perform(run, |()| Message::Noop)
    }

    fn save_data(&self) -> Task<Message> {
        let Some(s) = &self.session else {
            return Task::none();
        };
        static LAST: Mutex<u64> = Mutex::new(0);
        let data = Snapshot {
            server: s.server.id.clone(),
            v: 0,
            scan: String::new(),
            data: Pages(self.cache.clone()),
        };
        save_cache("data", &LAST, data)
    }

    pub fn gain(&self, song: &Song) -> f32 {
        let (st, rg) = (&self.cfg.settings, &song.rg);
        let g = [rg.track_gain, rg.album_gain];
        let p = [rg.track_peak, rg.album_peak];
        let i = match st.replaygain.as_str() {
            "track" => 0,
            "album" => 1,
            _ => return 1.0,
        };
        let peak = p[i].or(p[1 - i]).unwrap_or(1.0).max(1e-3);
        let db = g[i].or(g[1 - i]).unwrap_or(st.fallback_db) + st.preamp_db;
        let max = [f32::MAX, 1.0 / peak][usize::from(st.rg_clip)];
        10f32.powf(db / 20.0).min(max)
    }

    fn track(&self, song: &Song) -> Track {
        let st = &self.cfg.settings;
        let s = self.session.as_ref().expect("playback needs a session");
        let format = Some(st.transcode_format.as_str()).filter(|f| !f.is_empty());
        let (url, transcoded) = s.stream_url(song, format, st.transcode_max_bitrate);
        Track {
            id: song.id.to_string(),
            url,
            gain: self.gain(song),
            transcoded,
            duration: song.duration,
            rate: [song.sampling_rate, 48_000][usize::from(format == Some("opus"))],
            kbps: [song.bit_rate, 0][usize::from(transcoded)],
        }
    }

    fn disk(&self, covers: Option<u64>) -> Task<Message> {
        let dir = crate::api::cache_dir("");
        let scan = move || {
            covers.inspect(|&c| crate::api::prune(&dir.join("covers"), c));
            let files = crate::api::cache_files(&dir);
            files.iter().map(|f| f.2).sum::<u64>()
        };
        Task::perform(off(scan), |n| {
            let n: AnyData = Arc::new(n);
            Message::Loaded("disk".into(), 0, Ok(n))
        })
    }

    fn next_index(&self, manual: bool) -> Option<usize> {
        let (i, len) = (self.index, self.queue.len());
        if self.repeat == 2 && !manual {
            return (i < len).then_some(i);
        }
        let wrap = (self.repeat >= 1 && len > 0).then_some(0);
        (i + 1 < len).then_some(i + 1).or(wrap)
    }

    pub fn binding(&self, id: &str) -> &str {
        let default = KEYS.iter().find(|k| k.0 == id).expect("a known action").2;
        let keys = &self.cfg.settings.keys;
        keys.get(id).map_or(default, |s| s.as_str())
    }

    fn kept(&self) -> impl FnMut(&Song) -> bool + use<> {
        let words = self.cfg.settings.queue_skip.to_lowercase();
        let words = words.split(',').map(str::trim).filter(|w| !w.is_empty());
        let words: Vec<String> = words.map(String::from).collect();
        let mut scratch = String::new();
        move |s| {
            words.is_empty()
                || ![s.title.as_ref(), &s.artist, &s.album, &s.genre]
                    .into_iter()
                    .any(|field| {
                        scratch.clear();
                        if field.is_ascii() {
                            scratch.push_str(field);
                            scratch.make_ascii_lowercase();
                        } else {
                            scratch = field.to_lowercase();
                        }
                        words.iter().any(|word| scratch.contains(word))
                    })
        }
    }

    fn shared_queue(&self, key: &str) -> Option<Queue> {
        let page = || Some(self.cache.get(key)?.1.clone());
        let mut order = None;
        let base = match key.split(':').next()? {
            "liked" => Tracks::Songs(self.data::<Lib>("lib")?.songs.clone()),
            "album" => Tracks::Album(page()?.downcast().ok()?),
            "playlist" => {
                order = self.pl_rows(key).cloned();
                Tracks::Playlist(page()?.downcast().ok()?)
            }
            "songs" => match page()?.downcast::<Vec<u32>>() {
                Ok(rows) => {
                    order = Some(rows);
                    Tracks::Catalog(self.catalog.as_ref()?.data.clone())
                }
                Err(data) => Tracks::Page(data.downcast::<Page<Song>>().ok()?),
            },
            _ => return None,
        };
        Some(Queue {
            base,
            order,
            ..Default::default()
        })
    }

    fn start(&mut self, mut queue: Queue, src: String, i: usize, shuffled: bool) -> Task<Message> {
        let done = Task::batch(self.loaded.then(|| self.listen(false)));
        let had = !queue.is_empty();
        let mut at = i;
        let dirs = match &queue.base {
            Tracks::Catalog(_) => self.catalog.as_ref().is_some_and(|c| c.has_dirs),
            base => base.as_ref().iter().any(|s| s.is_dir),
        };
        if dirs || !self.cfg.settings.queue_skip.is_empty() {
            let mut keep = self.kept();
            let mut row = 0;
            let base = queue.base.clone();
            let songs = base.as_ref();
            Arc::make_mut(queue.order()).retain(|&n| {
                let s = &songs[n as usize];
                let ok = !s.is_dir && keep(s);
                if !ok && row < i && i != usize::MAX {
                    at -= 1;
                }
                row += 1;
                ok
            });
        }
        (self.queue, self.source, self.scrobbled) = (queue, src, true);
        self.replace_play();
        let i = at;
        self.shuffle = shuffled.then(|| shuffle(0..self.queue.len(), i));
        if self.queue.is_empty() {
            self.queue = Queue::default();
            (self.queue_y, self.qmove) = (0.0, None);
            (self.index, self.ctx, self.source) = Default::default();
            let t = had.then(|| self.toast("The queue filter removed all the songs."));
            return Task::batch([done, self.halt()].into_iter().chain(t));
        }
        Task::batch([done, self.play_index(if shuffled { 0 } else { i }, 0.0)])
    }

    fn play_index(&mut self, i: usize, at: f32) -> Task<Message> {
        if self.queue.is_empty() {
            return Task::none();
        }
        let done = Task::batch(self.loaded.then(|| self.listen(false)));
        (self.index, self.playing) = (i.min(self.queue.len() - 1), true);
        let song = &self.queue[self.real_at(self.index)];
        let t = self.track(song);
        let at = [0.0, at][usize::from(song.url.is_empty())];
        self.player.iter().for_each(|p| p.play(t.clone(), at));
        let began = self.began();
        self.position = at;
        Task::batch([done, began, self.listen(true)])
    }

    pub fn lead_artist(&self) -> Option<&str> {
        let s = self.current_song().filter(|s| s.url.is_empty())?;
        let id = s.artists.first().map_or(&*s.artist_id, |a| &a.id);
        (!id.is_empty()).then_some(id)
    }

    pub fn artist_cover<'a>(&'a self, id: &'a str) -> &'a str {
        let cover = self.find_artist(id).map(|a| &*a.cover);
        cover.filter(|c| !c.is_empty()).unwrap_or(id)
    }

    fn about(&mut self) -> Task<Message> {
        let go = self.panel == 1 && !self.full;
        let id = self.lead_artist().filter(|_| go);
        let id = id.map(|id| format!("info:{id}"));
        let lyr = go || self.route == "lyrics";
        let lyr = self.current_song().filter(|s| lyr && s.url.is_empty());
        let lyr = lyr.map(|s| format!("lyrics:{}", s.id));
        Task::batch([id, lyr].into_iter().flatten().map(|k| self.request(&k, 0)))
    }

    fn began(&mut self) -> Task<Message> {
        self.qmove = None;
        self.seek_preview = None;
        (self.position, self.scrobbled, self.heard, self.loaded) = (0.0, false, 0.0, true);
        (self.lyric, self.os.4) = (true, true);
        self.queue_next_refresh();
        let Some(song) = self.current_song().cloned() else {
            return Task::none();
        };
        self.recent.retain(|s| s.id != song.id);
        self.recent.insert(0, song.clone());
        self.recent.truncate(50);
        let song_id = song.id.clone();
        let now = |s: Session| async move { s.scrobble(&song_id, false).await };
        let msg = "Could not send the playing track to the server.";
        let on = self.cfg.settings.scrobble && song.url.is_empty();
        let now = Task::batch(on.then(|| self.call(now, msg, |_, ()| Task::none())));
        let lyr = self.about();
        #[cfg(all(unix, not(target_os = "macos")))]
        let files = self
            .session
            .as_ref()
            .map(|s| SIZES.map(|z| s.cover_file(self.cover_key(&song.cover), z)));
        static NOTES: AtomicU32 = AtomicU32::new(0);
        let seq = NOTES.fetch_add(1, Relaxed) + 1;
        let show = move || {
            static TURN: Mutex<()> = Mutex::new(());
            let _turn = TURN.lock().expect("the notification lock");
            if NOTES.load(Relaxed) != seq {
                return Ok(());
            }
            let mut n = notify_rust::Notification::new();
            let mut body = vec![&*song.artist, &*song.album];
            body.retain(|t| !t.is_empty());
            let body = body.join(crate::pages::DOT);
            n.appname("Navify")
                .summary(&song.title)
                .body(&body)
                .icon("navify");
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                static ID: AtomicU32 = AtomicU32::new(0);
                if let Some(p) = files.iter().flatten().find(|p| p.exists()) {
                    n.image_path(&p.to_string_lossy());
                }
                let caps = notify_rust::get_capabilities().map_err(|e| e.to_string())?;
                if caps.iter().any(|c| c == "body-markup") {
                    n.body(
                        &body
                            .replace('&', "&amp;")
                            .replace('<', "&lt;")
                            .replace('>', "&gt;"),
                    );
                }
                let h = n.id(ID.load(Relaxed)).show().map_err(|e| e.to_string())?;
                ID.store(h.id(), Relaxed);
                Ok::<_, String>(())
            }
            #[cfg(not(all(unix, not(target_os = "macos"))))]
            n.show().map(drop).map_err(|e| e.to_string())
        };
        let note =
            (self.cfg.settings.notify).then(|| blocking("Could not show a notification. ", show));
        Task::batch([lyr, now, Task::batch(note), self.save_later()])
    }

    pub fn pos(&self) -> f32 {
        let p = self.player.as_ref().filter(|_| self.loaded);
        p.map_or(self.position, |p| p.position())
    }

    pub fn clock(&self, preview: Option<f32>) -> Box<dyn Fn() -> f32 + Send> {
        let fixed = preview.unwrap_or(self.position);
        let p = self.player.as_ref();
        match p.filter(|_| self.loaded && preview.is_none()) {
            Some(p) => Box::new(p.clock()),
            None => Box::new(move || fixed),
        }
    }

    fn listen(&mut self, on: bool) -> Task<Message> {
        self.heard_stop = None;
        let enabled = self.cfg.settings.scrobble;
        let since = self.since.take();
        self.heard += since.map_or(0.0, |t| t.elapsed().as_secs_f32());
        self.since = on.then(Instant::now);
        self.listen_seq += 1;
        let ok = |s: &&Song| enabled && !self.scrobbled && s.duration > 0.0 && s.url.is_empty();
        let Some(song) = self.current_song().filter(ok) else {
            return Task::none();
        };
        let st = &self.cfg.settings;
        let pct = (song.duration * st.scrobble_pct / 100.0).min(240.0);
        let at = [pct, st.scrobble_secs][usize::from(st.scrobble_by_time)];
        let at = at.min(song.duration);
        let left = at - self.heard;
        let (id, base) = (song.id.clone(), song.play_count);
        if left <= 0.0 {
            self.scrobbled = true;
            let n = self.plays.get(&id).map_or(base, |&n| n.max(base));
            self.plays.insert(id.clone(), n + 1);
            let sent = id.clone();
            let done = |s: Session| async move { s.scrobble(&sent, true).await };
            return self.ask(done, move |a, r| {
                let Err(e) = r else {
                    return Task::none();
                };
                a.plays.entry(id).and_modify(|n| *n -= 1);
                a.toast(&format!(
                    "Could not send the played track to the server. {e}"
                ))
            });
        }
        let n = self.listen_seq;
        let heard =
            task(move |a| Task::batch((n == a.listen_seq).then(|| a.listen(a.since.is_some()))));
        let wait = on.then(|| later(left, heard).abortable());
        let (wait, stop) = wait.map_or((None, None), |(t, h)| (Some(t), Some(h.abort_on_drop())));
        self.heard_stop = stop;
        Task::batch(wait)
    }

    fn restore(&mut self) -> Task<Message> {
        if !self.cfg.settings.queue_sync || self.shot.is_some() {
            return Task::none();
        }
        let seq = self.play_seq;
        let ok = move |a: &mut App, (songs, index, pos): (Vec<Song>, usize, u64)| {
            if seq != a.play_seq || !a.cfg.settings.queue_sync {
                return Task::none();
            }
            if !songs.is_empty() && !a.loaded && a.queue.is_empty() {
                a.position = pos as f32 / 1000.0;
                a.index = index;
                if let Some(o) = &mut a.shuffle {
                    *o = shuffle(0..songs.len(), std::mem::take(&mut a.index));
                }
                a.queue = songs.into();
                a.ready(false);
            }
            a.about()
        };
        let fail = "Could not restore the play queue.";
        let lock = self.save_lock();
        let load = |s: Session| async move {
            let _saved = lock.lock().await;
            s.play_queue().await
        };
        self.call(load, fail, ok)
    }

    pub fn disc_load(&mut self) -> Task<Message> {
        let keys = crate::pages::disc_keys(self);
        Task::batch(keys.iter().map(|k| self.request(k, 0)))
    }

    pub fn repeat(&mut self) {
        self.repeat = (self.repeat + 1) % 3;
        self.queue_next_refresh();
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

    fn media_art(&self) -> Task<Message> {
        let Some((song, session)) = self.current_song().zip(self.session.as_ref()) else {
            return Task::none();
        };
        let key = self.cover_key(&song.cover).to_owned();
        if key.is_empty() {
            return Task::none();
        }
        let (s, size, id) = (session.clone(), self.bucket(56.0), key.clone());
        let lookup = off(move || {
            let file = cover_sizes(size)
                .map(|z| s.cover_file(&id, z))
                .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0));
            #[cfg(target_os = "linux")]
            let url = file
                .and_then(|p| reqwest::Url::from_file_path(p).ok())
                .map(String::from);
            #[cfg(not(target_os = "linux"))]
            let url = file.map(|p| format!("file://{}", p.display()));
            url
        });
        self.ask(
            |_| lookup,
            move |a, url| {
                let song = a.current_song();
                let same = song.is_some_and(|s| a.cover_key(&s.cover) == key);
                if same && a.os.2.is_none() {
                    a.os.2 = url;
                }
                Task::none()
            },
        )
    }

    fn want_covers(&mut self, ids: &[(String, u32)]) -> Task<Message> {
        let Some(s) = self.session.clone() else {
            return Task::none();
        };
        let visible = self.covers.visible.clone();
        let set = visible.lock().expect("cover set");
        let mut need = Vec::new();
        for &(ref id, size) in ids {
            self.covers.tick += 1;
            let (b, hash) = id.split_once('#').unwrap_or((id.as_str(), ""));
            let (t, e) = (self.covers.tick, self.covers.map.get_mut(b));
            let e = e.filter(|(h, ..)| hash.is_empty() || h == hash);
            let have = e.and_then(|(_, e, _)| e[slot(size)].as_mut());
            let have = have.map(|s| s.0 = t).is_some();
            let bad = self.covers.failed.contains(id);
            let raw = b.rsplit(':').next().unwrap_or_default();
            let current = set.get(b);
            let clash = superseded(id, current);
            if raw.is_empty()
                || have
                || bad
                || clash
                || !self.covers.want.insert((id.clone(), size))
            {
                continue;
            }
            need.push((id.clone(), size, current.is_some()));
        }
        drop(set);
        if need.is_empty() {
            return Task::none();
        }
        type Batch = Vec<(String, u32, Result<Decoded, String>)>;
        static ONE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        static NET: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);
        type Known = Option<(std::path::PathBuf, HashMap<String, Color>)>;
        static KNOWN: Mutex<Known> = Mutex::new(None);
        let dec = |items: Vec<(String, u32, Result<bytes::Bytes, String>)>, s: &Session| {
            let (file, s) = (s.cover_file("", 0).with_file_name("colors"), s.clone());
            async move {
                if items.is_empty() {
                    return Vec::new();
                }
                let _one = ONE.acquire().await.expect("the decode semaphore is open");
                off(move || {
                    let mut known = KNOWN.lock().expect("color lock");
                    if known.as_ref().is_none_or(|k| k.0 != file) {
                        let text = std::fs::read_to_string(&file).unwrap_or_default();
                        if text.len() > 1 << 20 {
                            let _ = std::fs::remove_file(&file);
                        }
                        let rgb = |l: &str| {
                            let (k, c) = l.rsplit_once(' ')?;
                            let [_, r, g, b] = u32::from_str_radix(c, 16).ok()?.to_be_bytes();
                            Some((k.to_string(), Color::from_rgb8(r, g, b)))
                        };
                        *known = Some((file.clone(), text.lines().filter_map(rgb).collect()));
                    }
                    let known = &mut known.as_mut().expect("loaded colors").1;
                    let mut add = String::new();
                    let out = items.into_iter().map(|(k, sz, b)| {
                        let c = known.get(&k).copied();
                        let r = b.and_then(|b| {
                            decode(b, &k, sz, c, &s.cover_file(&k, sz)).inspect_err(|_| {
                                for z in SIZES {
                                    let _ = std::fs::remove_file(s.cover_file(&k, z));
                                }
                            })
                        });
                        if let Ok((c, _, _)) = &r
                            && known.insert(k.clone(), *c).is_none()
                        {
                            let [r, g, b, _] = c.into_rgba8();
                            add += &format!("{k} {r:02x}{g:02x}{b:02x}\n");
                        }
                        (k, sz, r)
                    });
                    let out = out.collect::<Batch>();
                    if !add.is_empty() {
                        use std::io::Write;
                        let f = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&file);
                        let _ = f.and_then(|mut f| f.write_all(add.as_bytes()));
                    }
                    out
                })
                .await
            }
        };
        let apply = |a: &mut App, out: Batch| {
            let mut err = None;
            let art = a.media.is_some()
                && a.os.2.is_none()
                && a.current_song().is_some_and(|song| {
                    let key = a.cover_key(&song.cover);
                    out.iter().any(|(k, _, result)| k == key && result.is_ok())
                });
            let visible = a.covers.visible.clone();
            let visible = visible.lock().expect("cover set");
            for (id, size, r) in out {
                a.covers.want.remove(&(id.clone(), size));
                if superseded(&id, visible.get(bare(&id))) {
                    continue;
                }
                match r {
                    Ok(d) => a.covers.insert(id, size, d),
                    Err(e) if e.is_empty() => {
                        a.covers.shown.retain(|(k, z)| k != &id || *z != size)
                    }
                    Err(e) => {
                        a.covers.failed.insert(id.clone());
                        err = Some(e);
                    }
                }
            }
            drop(visible);
            let warning = err.map(|e| a.warn(e.clone(), &format!("Could not load a cover. {e}")));
            Task::batch(warning.into_iter().chain(art.then(|| a.media_art())))
        };
        self.covers.disk += 1;
        let load = async move {
            let (hit, mut miss, s) = off(move || {
                let (mut hit, mut miss) = (Vec::new(), Vec::new());
                for (k, sz, seen) in need {
                    let cached = cover_sizes(sz).find_map(|z| {
                        let bytes = std::fs::read(s.cover_file(&k, z)).ok()?;
                        (!bytes.is_empty()).then_some((z, bytes))
                    });
                    if let Some((z, bytes)) = cached {
                        hit.push((k.clone(), z.min(sz), Ok(bytes.into())));
                        if z >= sz {
                            continue;
                        }
                    }
                    miss.push((k, sz, seen));
                }
                (hit, miss, s)
            })
            .await;
            let mut out = dec(hit, &s).await;
            let bad = out.extract_if(.., |x| x.2.is_err());
            miss.extend(bad.map(|(k, sz, _)| (k, sz, false)));
            (out, miss)
        };
        self.ask(
            |_| load,
            move |a, (out, miss)| {
                a.covers.disk = a.covers.disk.saturating_sub(1);
                a.covers.wait &= a.covers.disk > 0;
                let mut tasks = vec![apply(a, out)];
                for (k, sz, seen) in miss {
                    let visible = visible.clone();
                    let net = move |s: Session| async move {
                        let _net = NET.acquire().await.expect("the cover semaphore is open");
                        let gone =
                            seen && !visible.lock().expect("cover set").contains_key(bare(&k));
                        let r = match gone {
                            true => Err(String::new()),
                            false => s.cover(&k, sz).await.map_err(|e| e.to_string()),
                        };
                        drop(_net);
                        dec(vec![(k, sz, r)], &s).await
                    };
                    tasks.push(a.ask(net, apply));
                }
                Task::batch(tasks)
            },
        )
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

    fn write<T, F>(
        &mut self,
        send: impl FnOnce(Session) -> F,
        done: impl FnOnce(&mut App, anyhow::Result<T>) -> Task<Message> + Send + 'static,
    ) -> Task<Message>
    where
        F: Future<Output = anyhow::Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        if self.session.is_none() {
            return Task::none();
        }
        self.writes += 1;
        if self.pending.contains("lib#0") {
            self.asked.insert("lib".into(), None);
        }
        self.ask(send, move |a, r| {
            a.writes -= 1;
            let done = done(a, r);
            if a.writes > 0 || a.pending.contains("lib#0") || a.asked.remove("lib").is_none() {
                return done;
            }
            a.stale.insert("lib".into());
            Task::batch([done, a.request("lib", 0)])
        })
    }

    fn put<F>(
        &mut self,
        items: Vec<Item>,
        to: u8,
        send: impl FnOnce(Session) -> F,
        fail: &'static str,
        undo: impl FnOnce(&mut App, Vec<Item>) + Send + 'static,
    ) -> Task<Message>
    where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let (tx, rx) = watch::channel(());
        let mut earlier = Vec::new();
        for (key, was) in &items {
            let e = self.busy.entry(key.clone());
            let e = e.or_insert_with(|| (0, *was, rx.clone()));
            if e.0 > 0 {
                earlier.push(std::mem::replace(&mut e.2, rx.clone()));
            }
            e.0 += 1;
        }
        let send = |s| {
            let send = send(s);
            async move {
                for mut rx in earlier {
                    let _ = rx.changed().await;
                }
                send.await
            }
        };
        self.write(send, move |a, r| {
            drop(tx);
            let back = items.into_iter().filter_map(|(key, _)| {
                let e = a.busy.get_mut(&key).expect("a pending item");
                e.0 -= 1;
                if r.is_ok() {
                    e.1 = Some(to);
                }
                if e.0 > 0 {
                    return None;
                }
                let (_, saved, _) = a.busy.remove(&key)?;
                (saved != Some(to)).then_some((key, saved))
            });
            let back = back.collect();
            let Err(e) = r else {
                return Task::none();
            };
            undo(a, back);
            a.toast(&format!("{fail} {e}"))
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

    pub fn key_of(&self, route: &str) -> String {
        match (route.split_once(':'), self.current_song()) {
            (None, _) if matches!(route, "settings" | "login" | "search" | "genres") => {
                "genres".into()
            }
            (None, Some(s)) if route == "lyrics" && s.url.is_empty() => format!("lyrics:{}", s.id),
            (None, _) if matches!(route, "lyrics" | "liked") => "lib".into(),
            (Some(("discography", a)), _) => format!("artist:{}", a.split(':').next().unwrap_or(a)),
            _ => route.into(),
        }
    }

    fn page_keys(&self) -> Vec<String> {
        let key = self.key_of(&self.route);
        let mut keys = vec![key];
        if keys[0] != "lib" {
            keys.push("lib".into());
        }
        if let Some(id) = self.route.strip_prefix("artist:") {
            keys.extend(["top", "info", "appears"].map(|k| format!("{k}:{id}")));
            if self.cfg.settings.banners
                && let Some(a) = self.find_artist(id)
            {
                keys.push(a.banner_key());
            }
        }
        keys
    }

    pub(crate) fn scroll_to(&self, y: f32) -> Task<Message> {
        self.at.set(y);
        STILL.store(true, Relaxed);
        op::scroll_to(crate::view::SCROLL, AbsoluteOffset { x: 0.0, y })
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

    fn local(&self, key: &str) -> Option<AnyData> {
        let catalog = self.catalog.as_ref()?;
        if let Some(q) = key.strip_prefix("search:") {
            return Some(Arc::new(crate::api::find(
                &catalog.data,
                &catalog.hay,
                q,
                20,
            )));
        }
        if let Some(id) = key.strip_prefix("playlist:") {
            let p = self.playlist(id).filter(|p| p.rules.is_null())?;
            let ids = &self
                .data::<Lists>("lists")?
                .get(id)
                .filter(|l| !l.0.is_empty() && l.0 == p.changed)?
                .1;
            let v: Option<Vec<Song>> = ids.iter().map(|id| catalog.song(id).cloned()).collect();
            return Some(Arc::new((p.clone(), v?)));
        }
        let key = match key {
            "songs" | "songs:" => "songs:name",
            "albums" | "albums:" => "albums:newest",
            _ => key,
        };
        if let Some(order) = catalog.order(key) {
            return Some(order);
        }
        let (artists, albums, songs) = &*catalog.data;
        let (kind, arg) = key.split_once(':').unwrap_or((key, ""));
        let low = |s: &str| s.to_lowercase();
        Some(match (kind, arg) {
            ("genres", _) => {
                let all = albums.iter().flat_map(Album::genre_names);
                let distinct: HashSet<_> = all.filter(|g| !g.is_empty()).collect();
                let mut all: Vec<_> = distinct.into_iter().collect();
                all.sort_by_cached_key(|g| (low(g), *g));
                let all = all.into_iter().map(|g| crate::api::Genre {
                    name: g.to_string(),
                });
                Arc::new(all.collect::<Vec<_>>())
            }
            ("genre", g) => {
                let order = catalog.order("albums:newest").expect("album order");
                let ids = order.iter().copied().filter(|&i| {
                    albums[i as usize]
                        .genre_names()
                        .any(|n| n.eq_ignore_ascii_case(g))
                });
                Arc::new(ids.collect::<Vec<_>>())
            }
            ("artist" | "top" | "appears", id) => {
                let on = |s: &Song| *s.artist_id == *id || s.artists.iter().any(|a| *a.id == *id);
                match kind {
                    "artist" => {
                        let mut a = artists.iter().find(|a| *a.id == *id)?.clone();
                        let v = catalog.releases(id);
                        a.song_count = v.iter().map(|x| x.song_count).sum();
                        Arc::new((a, v))
                    }
                    "top" => {
                        let ranks = songs.iter().map(|s| on(s).then_some(0));
                        let best = crate::api::top(songs, 10, ranks, |s| s.play_count);
                        Arc::new(best.map(|i| songs[i].clone()).collect::<Vec<_>>())
                    }
                    _ => {
                        let ids: HashSet<&str> = songs
                            .iter()
                            .filter(|s| on(s))
                            .map(|s| &*s.album_id)
                            .collect();
                        let mut v: Vec<Album> = albums
                            .iter()
                            .filter(|a| ids.contains(&*a.id) && !a.by(id))
                            .cloned()
                            .collect();
                        v.sort_by_key(|a| std::cmp::Reverse(a.year));
                        Arc::new(v)
                    }
                }
            }
            _ => return None,
        })
    }

    fn seed(&self, key: &str) -> Option<AnyData> {
        let (kind, id) = key.split_once(':')?;
        if self.cache.get(key).is_some_and(|(_, v)| !v.is::<String>()) {
            return None;
        }
        let catalog = self.catalog.as_ref();
        Some(match kind {
            "album" => {
                let album = self.find_album(id)?;
                let songs = catalog.map_or_else(Vec::new, |c| {
                    let song = |i: u32| &c.data.2[i as usize];
                    let start = c.by_album.partition_point(|&i| &*song(i).album_id < id);
                    c.by_album[start..]
                        .iter()
                        .map(|&i| song(i))
                        .take_while(|s| &*s.album_id == id)
                        .cloned()
                        .collect::<Vec<Song>>()
                });
                Arc::new((album, songs))
            }
            "artist" => Arc::new((
                self.find_artist(id)?.clone(),
                catalog.map_or_else(Vec::new, |c| c.releases(id)),
            )),
            "playlist" => Arc::new((self.playlist(id)?.clone(), Vec::<Song>::new())),
            _ => return None,
        })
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

    fn halt(&mut self) -> Task<Message> {
        let l = self.listen(false);
        self.seek_preview = None;
        (self.playing, self.loaded) = (false, false);
        self.player.iter().for_each(|p| p.stop());
        l
    }

    fn queue_next_refresh(&self) {
        if let Some(p) = &self.player {
            let song = |n| &self.queue[self.real_at(n)];
            let n = self.next_index(false);
            let n = n.filter(|_| self.sleep != Some(None));
            let n = n.filter(|&n| [n, self.index].iter().all(|&n| song(n).url.is_empty()));
            p.queue_next(n.map(|n| self.track(song(n))));
        }
    }

    pub(crate) fn sleep(&mut self, secs: Option<u16>) -> Task<Message> {
        let wait = secs.filter(|&s| s > 0).map(f32::from);
        let at = wait.map(|s| Instant::now() + Duration::from_secs_f32(s));
        (self.menu, self.sleep) = (None, secs.map(|_| at));
        self.queue_next_refresh();
        let text = ["The sleep timer is off.", "The sleep timer is on."];
        let note = self.toast(text[usize::from(secs.is_some())]);
        let stop = task(move |a| match a.sleep == Some(at) {
            true => {
                a.sleep = None;
                Task::batch(a.playing.then(|| a.update(Message::Toggle)))
            }
            false => Task::none(),
        });
        Task::batch([note].into_iter().chain(wait.map(|s| later(s, stop))))
    }

    pub(crate) fn ready(&mut self, device: bool) {
        let t = self
            .current_song()
            .map(|s| (self.track(s), s.url.is_empty() && !self.loaded));
        let Some((mut t, live)) = t else {
            return;
        };
        let rate = [t.rate, 48_000][usize::from(t.rate == 0)];
        t.rate = [0, rate][usize::from(device)];
        if !live {
            t.url.clear();
        }
        if let Some(p) = &self.player {
            p.warm(t, self.position);
        }
    }

    fn warm(&mut self) -> Option<Task<Message>> {
        self.player.as_ref()?;
        let row = self.hover.as_deref().and_then(|h| h.rsplit_once('#'));
        let row = row.and_then(|(k, n)| Some((k, n.parse::<usize>().ok()?)));
        let tag = if row.is_some() {
            &self.hover
        } else {
            &self.aim
        };
        if tag.is_none() || self.warmed == *tag {
            return None;
        }
        let song = match row {
            Some((k, n)) => self.songs_of(k).and_then(|v| v.0.get(n)),
            None => {
                let aim = self.aim.as_deref().filter(|_| self.shuffle.is_none());
                let mapped = aim
                    .filter(|a| a.starts_with("discography:"))
                    .map(|a| self.key_of(a));
                mapped
                    .as_deref()
                    .or(aim)
                    .and_then(|a| self.songs_of(a)?.0.get(0))
            }
        };
        let t = self.track(song.filter(|s| s.url.is_empty())?);
        let tag = tag.clone();
        self.aim = self.aim.take().filter(|_| row.is_none());
        self.warmed.clone_from(&tag);
        let at = CURSOR.load(Relaxed);
        let send = move |a: &mut App| {
            if a.warmed == tag {
                a.warm_stop = None;
                if let Some(p) = &a.player {
                    p.warm(t.clone(), 0.0);
                }
            }
        };
        if std::mem::replace(&mut self.warm_at, at) != at {
            send(self);
            return None;
        }
        let (wait, stop) = later(0.3, act(send)).abortable();
        self.warm_stop = Some(stop.abort_on_drop());
        Some(wait)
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

    pub fn q_drop(&mut self) -> Task<Message> {
        let ok = |&(f, t): &(usize, usize)| {
            f != t && f.min(t) > self.index && f.max(t) < self.queue.len()
        };
        let Some((f, t)) = self.qmove.take().filter(ok) else {
            return Task::none();
        };
        fn move_row<T>(v: &mut [T], f: usize, t: usize) {
            if f < t {
                v[f..=t].rotate_left(1);
            } else {
                v[t..=f].rotate_right(1);
            }
        }
        match self.shuffle.as_mut() {
            Some(o) => move_row(o, f, t),
            None => move_row(Arc::make_mut(self.queue.order()).as_mut_slice(), f, t),
        }
        self.queue_edited()
    }

    pub fn q_clear(&mut self) -> Task<Message> {
        self.replace_play();
        let done = self.halt();
        (self.queue, self.index, self.position) = (Default::default(), 0, 0.0);
        (self.ctx, self.source, self.qmove) = (String::new(), String::new(), None);
        self.queue_y = 0.0;
        self.shuffle = self.shuffle.as_ref().map(|_| Vec::new());
        Task::batch([done, self.save_later()])
    }

    pub fn retry(&mut self) -> Task<Message> {
        let key = self.key_of(&self.route);
        self.cache.remove(&key);
        self.request(&key, 0)
    }

    fn focus_move(&self, back: bool) -> Task<Message> {
        let layer = self.modal.is_some() || self.menu.is_some();
        layer_focus(layer, move |cur, n| match cur {
            Some(i) => (i + if back { n - 1 } else { 1 }) % n,
            None if back => n - 1,
            None => 0,
        })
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

    fn media_init(&mut self, hwnd: isize) -> Task<Message> {
        let (tx, h) = (CH.0.clone(), hwnd as *mut std::ffi::c_void);
        let c = media::PlatformConfig {
            display_name: "navify",
            dbus_name: "navify",
            hwnd: (hwnd != 0).then_some(h),
        };
        let m = media::MediaControls::new(c);
        let send = move |e: media::MediaControlEvent| {
            drop(tx.send(task(move |a| a.media(e.clone()))));
        };
        match m.and_then(|mut m| m.attach(send).map(|()| m)) {
            Ok(m) => {
                (self.media, self.os) = (Some(m), Default::default());
                Task::none()
            }
            Err(e) => self.toast(&format!("Media controls are not available. {e:?}")),
        }
    }

    fn media(&mut self, e: media::MediaControlEvent) -> Task<Message> {
        use media::{MediaControlEvent as E, SeekDirection as D};
        let dir = |d: D| [-1.0, 1.0][usize::from(matches!(d, D::Forward))];
        let m = match e {
            E::Toggle => Message::Toggle,
            E::Play if !self.playing => Message::Toggle,
            E::Pause | E::Stop if self.playing => Message::Toggle,
            E::Next => Message::Next(true),
            E::Previous => Message::Prev,
            E::Seek(d) => Message::Step(false, dir(d)),
            E::SeekBy(d, t) => Message::Seek((self.pos() + dir(d) * t.as_secs_f32()).max(0.0)),
            E::SetPosition(p) => Message::Seek(p.0.as_secs_f32()),
            E::SetVolume(v) if v.is_finite() => Message::Vol(v.clamp(0.0, 1.0) as f32),
            E::Quit => Message::Close,
            E::Raise => Message::ShowWindow,
            _ => return Task::none(),
        };
        self.update(m)
    }

    fn audio(&mut self, n: u64, e: navify_audio::Event) -> Task<Message> {
        if self.player.as_ref().is_some_and(|p| p.plays() != n) {
            return Task::none();
        }
        match e {
            navify_audio::Event::Started(id) => {
                let done = self.listen(false);
                let next = self.next_index(false);
                let at = |n: &usize| {
                    self.queue
                        .get(self.real_at(*n))
                        .is_some_and(|s| s.id.as_ref() == id)
                };
                let mut rest = (self.index + 1..self.queue.len()).chain(0..self.index);
                let Some(n) = next.filter(at).or_else(|| rest.find(at)) else {
                    return Task::batch([done, self.update(Message::Next(false))]);
                };
                self.index = n;
                Task::batch([done, self.began(), self.listen(self.playing)])
            }
            navify_audio::Event::Ended if self.sleep == Some(None) => {
                let next = self.next_index(false).unwrap_or(0);
                let done = self.halt();
                (self.sleep, self.index, self.position, self.os.4) = (None, next, 0.0, true);
                Task::batch([done, self.save_later()])
            }
            navify_audio::Event::Ended => self.update(Message::Next(false)),
            navify_audio::Event::Error(e) => {
                let done = self.listen(false);
                (self.position, self.playing, self.loaded) = (self.pos(), false, false);
                Task::batch([done, self.toast(&format!("Playback failed. {e}"))])
            }
        }
    }

    fn load_songs(
        &mut self,
        route: String,
        replace: bool,
        empty: &'static str,
        fail: &'static str,
        then: impl FnOnce(&mut App, Vec<Song>, String) -> Task<Message> + Send + 'static,
    ) -> Task<Message> {
        let artist = route
            .strip_prefix("artist:")
            .and_then(|id| self.find_artist(id))
            .map(|a| a.name.clone())
            .filter(|s| !s.is_empty());
        let load = |s: Session| async move {
            let (kind, id) = route.split_once(':').unwrap_or((&route, ""));
            let sort = if id.is_empty() { "name" } else { id };
            Ok::<_, anyhow::Error>(match kind {
                "album" => s.album(id).await.map(|(a, v)| (v, a.name.to_string()))?,
                "playlist" => s.playlist(id).await.map(|(p, v)| (v, p.name))?,
                "artist" => {
                    let name = match artist {
                        Some(name) => name,
                        None if !s.server.native
                            && !s.server.ext.iter().any(|e| e == "topSongsByArtistId") =>
                        {
                            s.artist(id).await?.0.name
                        }
                        None => {
                            let ((a, _), t) = tokio::try_join!(s.artist(id), s.top_songs(id))?;
                            return Ok((t, a.name.to_string()));
                        }
                    };
                    (s.artist_top(id, Some(&name)).await?, name.to_string())
                }
                "liked" => (s.all_songs("starred").await?, "Liked Songs".into()),
                "songs" => (s.all_songs(sort).await?, "Songs".into()),
                _ => (Vec::new(), String::new()),
            })
        };
        let seq = replace.then(|| self.replace_play());
        let ok = move |a: &mut App, (v, src): (Vec<Song>, String)| {
            if let Some(seq) = seq {
                if a.play_seq != seq {
                    return Task::none();
                }
                a.play_stop = None;
            }
            match v.is_empty() {
                true => a.toast(empty),
                false => then(a, v, src),
            }
        };
        let load = self.call(load, fail, ok);
        if !replace {
            return load;
        }
        let (load, stop) = load.abortable();
        self.play_stop = Some(stop.abort_on_drop());
        load
    }

    fn replace_play(&mut self) -> u64 {
        self.play_stop = None;
        self.play_seq += 1;
        self.play_seq
    }

    fn play_part(
        &mut self,
        key: String,
        part: Queue,
        src: String,
        n: usize,
        sh: bool,
    ) -> Task<Message> {
        if !self.cfg.settings.queue_skip.is_empty() && !part.iter().any(self.kept()) {
            let ctx = key.clone();
            let start = move |a: &mut App, songs: Vec<Song>, src| {
                a.ctx = ctx;
                a.start(songs.into(), src, n, sh)
            };
            return self.load_songs(key, true, "Nothing to play.", "Could not play.", start);
        }
        self.ctx.clone_from(&key);
        let now = self.start(part, src, n, sh);
        let rest = move |a: &mut App, v: Vec<Song>, _| {
            if a.queue.is_empty() {
                return Task::none();
            }
            let mut v = v;
            if !a.cfg.settings.queue_skip.is_empty() {
                v.retain(a.kept());
            }
            let cur = a.real_at(a.index);
            let same = |i: usize| v.get(i).is_some_and(|s| s.id == a.queue[i].id);
            let at = if same(cur) {
                cur
            } else if let Some(i) = v.iter().position(|s| s.id == a.queue[cur].id) {
                i
            } else {
                return Task::none();
            };
            if let Some(order) = &a.shuffle {
                let mut done = Vec::with_capacity(v.len());
                let mut seen = HashSet::new();
                let at32 = row32(at);
                for &i in &order[..a.index] {
                    let row = i as usize;
                    let p = if same(row) {
                        Some(i)
                    } else {
                        v.iter().position(|s| s.id == a.queue[row].id).map(row32)
                    };
                    if let Some(p) = p
                        && p != at32
                        && seen.insert(p)
                    {
                        done.push(p);
                    }
                }
                let index = done.len();
                done.extend(
                    shuffle(0..v.len(), at)
                        .into_iter()
                        .filter(|i| !seen.contains(i)),
                );
                (a.index, a.shuffle) = (index, Some(done));
            } else {
                a.index = at;
            }
            (a.queue, a.qmove) = (v.into(), None);
            a.queue_next_refresh();
            a.save_later()
        };
        let fail = "Could not load all the songs of the list.";
        let rest = self.load_songs(key, true, "Nothing to play.", fail, rest);
        Task::batch([now, rest])
    }

    fn queue_edited(&mut self) -> Task<Message> {
        if self.play_stop.is_some() {
            self.replace_play();
        }
        self.queue_next_refresh();
        self.save_later()
    }

    fn play_from(&mut self, key: String, mode: u8, row: Option<usize>) -> Task<Message> {
        let mode = if mode == 0 {
            self.cfg.settings.play_mode
        } else {
            mode
        };
        let sh = mode == 1 || self.shuffle.is_some();
        let n = row.unwrap_or(if sh { usize::MAX } else { 0 });
        if row.is_none() {
            self.menu = None;
        }
        let play = move |a: &mut App, v: Vec<Song>, src, ctx: String| {
            if v.is_empty() {
                return a.toast("Nothing to play.");
            }
            if mode >= 2 {
                return a.update(Message::Queue(v, mode == 3));
            }
            a.ctx = ctx;
            let sh = mode == 1 || a.shuffle.is_some();
            a.start(v.into(), src, if sh { usize::MAX } else { 0 }, sh)
        };
        if let Some((list, src)) = self.songs_of(&key) {
            if let Some(i) = row {
                let Some(song) = list.get(i).filter(|s| !s.is_dir) else {
                    return Task::none();
                };
                if mode >= 2 {
                    return self.update(Message::Queue(vec![song.clone()], mode == 3));
                }
            }
            let partial = self.partial(&key);
            if mode < 2
                && !list.is_empty()
                && !(partial && sh && row.is_none())
                && let Some(queue) = self
                    .shared_queue(&key)
                    .or_else(|| row.map(|_| Queue::from(list.iter().cloned().collect::<Vec<_>>())))
            {
                let src = src.to_owned();
                if partial {
                    return self.play_part(key, queue, src, n, sh);
                }
                self.ctx = key;
                return self.start(queue, src, n, sh);
            }
            if !partial && !list.0.is_empty() {
                let v = list.iter().filter(|s| !s.is_dir).cloned().collect();
                let src = src.to_owned();
                return play(self, v, src, key);
            }
        } else if row.is_some() {
            return self.update(Message::PlayCtx(key, 0));
        }
        let ctx = key.clone();
        self.load_songs(
            key,
            mode < 2,
            "Nothing to play.",
            "Could not play.",
            move |a, v, src| play(a, v, src, ctx),
        )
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

fn keys(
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

fn decode(
    raw: bytes::Bytes,
    k: &str,
    size: u32,
    color: Option<Color>,
    file: &std::path::Path,
) -> Result<Decoded, String> {
    use {::image::GenericImageView, ::image::ImageReader, std::hash::BuildHasher};
    let wide = k.strip_prefix('b').and_then(|r| r.split_once(':'));
    let wide = wide.and_then(|(n, _)| n.parse::<f32>().ok());
    let (size, round) = (wide.map_or(size, |_| 1280), k.starts_with("o:"));
    let aspect = wide.map_or(5.0 / 3.0 * f32::from(k.starts_with("w:")), |n| n / 10.0);
    let png = raw.starts_with(b"\x89PNG");
    if aspect == 0.0
        && !round
        && let Some(c) = color
        && let Some((w, h)) = ImageReader::new(std::io::Cursor::new(&raw))
            .with_guessed_format()
            .ok()
            .and_then(|r| r.into_dimensions().ok())
        && w <= size
        && h <= size
    {
        return Ok((c, image::Handle::from_bytes(raw.clone()), raw.len()));
    }
    static BIG: std::sync::Mutex<Vec<(u64, Decoded)>> = std::sync::Mutex::new(Vec::new());
    let hash = std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default();
    let key = hash.hash_one((&raw[..], size, round, aspect.to_bits()));
    let save = |img: &::image::RgbaImage, big: bool| {
        use ::image::{RgbImage, buffer::ConvertBuffer, codecs::jpeg::JpegEncoder};
        let mut out = std::io::Cursor::new(Vec::new());
        match img.pixels().all(|p| p[3] == 255) {
            true => ConvertBuffer::<RgbImage>::convert(img)
                .write_with_encoder(JpegEncoder::new_with_quality(&mut out, 90))
                .ok()?,
            false if big => img.write_to(&mut out, ::image::ImageFormat::Png).ok()?,
            false => return None,
        }
        if !big && out.get_ref().len() >= raw.len() {
            return None;
        }
        config::write(file, out.get_ref(), false).ok()?;
        Some(bytes::Bytes::from(out.into_inner()))
    };
    let cached = BIG
        .lock()
        .expect("cover lock")
        .iter()
        .find(|e| e.0 == key)
        .map(|e| e.1.clone());
    if let Some(d) = cached {
        if !round
            && let image::Handle::Rgba {
                width,
                height,
                pixels,
                ..
            } = &d.1
        {
            let img = ::image::RgbaImage::from_raw(*width, *height, pixels.to_vec());
            save(&img.expect("the pixels fit the size"), true);
        }
        return Ok(d);
    }
    let mut img = ::image::load_from_memory(&raw).map_err(|e| e.to_string())?;
    if aspect > 0.0 {
        let h = ((img.width() as f32 / aspect) as u32).min(img.height());
        let w = ((h as f32 * aspect) as u32).min(img.width());
        img = img.crop_imm((img.width() - w) / 2, (img.height() - h) * 3 / 10, w, h);
    }
    let big = img.width() > size || img.height() > size;
    if big {
        img = img.thumbnail(size, size);
    }
    let color = color.unwrap_or_else(|| {
        let hsl = |[r, g, b]: [f32; 3]| {
            let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
            let (d, l) = (mx - mn, (mx + mn) / 2.0);
            let h = match () {
                _ if d == 0.0 => 0.0,
                _ if mx == r => ((g - b) / d).rem_euclid(6.0),
                _ if mx == g => (b - r) / d + 2.0,
                _ => (r - g) / d + 4.0,
            };
            (h * 60.0, d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6), l)
        };
        let ok = |c: [f32; 3]| {
            let (h, s, l) = hsl(c);
            l > 0.05 && l < 0.95 && !((10.0..=37.0).contains(&h) && s <= 0.82)
        };
        let rgb = |q: [u8; 3]| q.map(|c| f32::from(c << 3) / 255.0);
        let mut samples = Vec::with_capacity(64 * 64);
        let sample = |i: u32, n: u32| ((2 * i + 1) * n) / 128;
        if img.width() > 0 && img.height() > 0 {
            for y in 0..64 {
                let y = sample(y, img.height());
                for x in 0..64 {
                    let [r, g, b, _] = img.get_pixel(sample(x, img.width()), y).0;
                    samples.push([r >> 3, g >> 3, b >> 3]);
                }
            }
        }
        samples.sort_unstable();
        let mut colors: Vec<_> = samples
            .chunk_by(|a, b| a == b)
            .map(|s| (s[0], s.len() as u32))
            .filter(|x| ok(rgb(x.0)))
            .collect();
        fn group(b: &mut [([u8; 3], u32)]) -> (u32, usize, &mut [([u8; 3], u32)]) {
            let span = [0, 1, 2].map(|i| {
                let values = b.iter().map(|x| x.0[i]);
                values.clone().max().unwrap_or(0) - values.min().unwrap_or(0)
            });
            let volume = span.map(|s| u32::from(s) + 1).into_iter().product::<u32>();
            let axis = (0..3).max_by_key(|&i| span[i]).expect("three channels");
            (volume, axis, b)
        }
        let mut boxes = vec![group(colors.as_mut_slice())];
        while boxes.len() < 16 {
            let k = (0..boxes.len()).max_by_key(|&i| boxes[i].0).expect("a box");
            let (vol, axis, b) = boxes.swap_remove(k);
            if b.len() < 2 {
                boxes.push((vol, axis, b));
                break;
            }
            b.sort_by_key(|x| x.0[axis]);
            let mut left = b.iter().map(|x| x.1).sum::<u32>().div_ceil(2);
            let at = b
                .iter()
                .position(|x| {
                    left = left.saturating_sub(x.1);
                    left == 0
                })
                .expect("a median");
            let (a, b) = b.split_at_mut((at + 1).min(b.len() - 1));
            boxes.extend([group(a), group(b)]);
        }
        let sw: Vec<([f32; 3], f32)> = boxes
            .into_iter()
            .map(|(_, _, b)| b)
            .filter(|b| !b.is_empty())
            .map(|b| {
                let n = b.iter().map(|x| x.1).sum::<u32>();
                let avg = [0, 1, 2].map(|i| {
                    let t: u32 = b.iter().map(|x| u32::from(x.0[i]) * x.1).sum();
                    ((t + n / 2) / n) as u8
                });
                (rgb(avg), n as f32)
            })
            .filter(|w| ok(w.0))
            .collect();
        let bright = |c| hsl(c).2 >= 0.8 && hsl(c).1 < 0.25;
        let top = sw.iter().filter(|w| !bright(w.0));
        let top = top.map(|w| w.1).fold(0.0, f32::max);
        let pick = |good: &dyn Fn(&[f32; 3]) -> bool, l: [f32; 3], s: [f32; 3]| {
            let fit = sw
                .iter()
                .filter(|w| w.1 >= top * 0.1 && good(&w.0))
                .filter_map(|&(c, n)| {
                    let (_, cs, cl) = hsl(c);
                    let fit = (s[0]..=s[2]).contains(&cs) && (l[0]..=l[2]).contains(&cl);
                    let score = (1.0 - (cs - s[1]).abs()) * 0.24 + (1.0 - (cl - l[1]).abs()) * 0.52;
                    fit.then_some((score + (n / top).min(1.0) * 0.24, c))
                });
            fit.max_by(|a, b| a.0.total_cmp(&b.0)).map(|x| x.1)
        };
        let clear = |c: &[f32; 3]| Color::from(*c).relative_luminance() <= 0.31;
        let yellow = |c: &[f32; 3]| (37.0..70.0).contains(&hsl(*c).0);
        pick(&clear, [0.3, 0.5, 0.7], [0.35, 1.0, 1.0])
            .or_else(|| pick(&clear, [0.0, 0.26, 0.45], [0.35, 1.0, 1.0]))
            .or_else(|| pick(&|c| !yellow(c), [0.3, 0.74, 1.0], [0.35, 1.0, 1.0]))
            .or_else(|| pick(&yellow, [0.3, 0.74, 1.0], [0.35, 1.0, 1.0]))
            .or_else(|| pick(&|_| true, [0.15, 0.26, 0.45], [0.05, 0.3, 0.4]))
            .map_or(Color::from_rgb8(83, 83, 83), Color::from)
    });
    if aspect == 0.0 && !big && !round {
        let small = png.then(|| save(&img.into_rgba8(), false)).flatten();
        let raw = small.unwrap_or(raw);
        return Ok((color, image::Handle::from_bytes(raw.clone()), raw.len()));
    }
    let mut img = img.into_rgba8();
    if big && aspect == 0.0 && !round {
        save(&img, true);
    }
    let (w, h) = img.dimensions();
    let r = w.min(h) as f32 / 2.0;
    if round {
        for (x, y, p) in img.enumerate_pixels_mut() {
            let d = (x as f32 + 0.5 - w as f32 / 2.0).hypot(y as f32 + 0.5 - h as f32 / 2.0);
            p.0[3] = (p.0[3] as f32 * (r - d + 0.5).clamp(0.0, 1.0)) as u8;
        }
    }
    let n = (w * h * 4) as usize;
    let d = (color, image::Handle::from_rgba(w, h, img.into_raw()), n);
    if big && aspect == 0.0 && size <= 300 {
        let mut all = BIG.lock().expect("cover lock");
        all.truncate(3);
        all.insert(0, (key, d.clone()));
    }
    Ok(d)
}

async fn fetch(
    s: Session,
    k: String,
    offset: usize,
    old: Option<AnyData>,
    name: Option<Arc<str>>,
) -> anyhow::Result<AnyData> {
    let (kind, arg) = k.split_once(':').unwrap_or((&k, ""));
    let or = |d: &'static str| if arg.is_empty() { d } else { arg };
    Ok(match kind {
        "home" => {
            let l = |t| s.album_page(t, &[], 0, 12, false);
            match old.as_ref().and_then(|o| o.downcast_ref::<Home>()) {
                Some([_, a, _, x]) => {
                    let (r, f) = tokio::try_join!(l("recent"), l("frequent"))?;
                    Arc::new([r.0, a.clone(), f.0, x.clone()]) as AnyData
                }
                None => {
                    let (r, a, f, x) =
                        tokio::try_join!(l("recent"), l("newest"), l("frequent"), l("random"))?;
                    Arc::new([r.0, a.0, f.0, x.0]) as AnyData
                }
            }
        }
        "lib" => {
            let seen = async {
                Ok(match s.server.native {
                    true => s.stars().await?,
                    false => vec![],
                })
            };
            let (playlists, seen) = tokio::try_join!(s.playlists(), seen)?;
            let old = old.as_ref().and_then(|o| o.downcast_ref::<Lib>());
            let (artists, albums, songs) = match old {
                Some(o) if !seen.is_empty() && o.seen == seen => {
                    (o.artists.clone(), o.albums.clone(), o.songs.clone())
                }
                _ => {
                    let (ar, al, mut songs) = s.starred().await?;
                    songs.sort_by(|a, b| b.starred_at.cmp(&a.starred_at));
                    (ar, al, Arc::new(songs))
                }
            };
            Arc::new(Lib {
                playlists,
                artists,
                albums,
                songs,
                duration: OnceLock::new(),
                seen,
            })
        }
        "album" => Arc::new(s.album(arg).await?),
        "artist" => {
            let (a, mut albums) = s.artist(arg).await?;
            releases(&mut albums);
            Arc::new((a, albums))
        }
        "top" => Arc::new(s.artist_top(arg, name.as_deref()).await?),
        "info" => Arc::new(s.artist_info(arg).await?),
        "appears" => Arc::new(s.appears(arg).await?),
        "banner" => {
            let url = s.banner(arg).await.unwrap_or_default();
            if !url.is_empty() {
                let _ = s.cover(&url, 640).await;
            }
            Arc::new(url)
        }
        "playlist" => Arc::new(s.playlist(arg).await?),
        "albums" => Arc::new(s.albums(or("newest"), &[], offset, PAGE).await?),
        "artists" => {
            let n = if s.server.native { PAGE } else { usize::MAX };
            Arc::new(s.artists(offset, n).await?)
        }
        "songs" => Arc::new(s.songs(or("name"), offset, PAGE).await?),
        "genre" => Arc::new(s.albums("newest", &[("genre", arg)], offset, PAGE).await?),
        "genres" => Arc::new(s.genres().await?),
        "folders" => Arc::new(s.indexes().await?),
        "radio" => Arc::new(s.radios().await?),
        "folder" => Arc::new(s.directory(arg).await?),
        "lyrics" => Arc::new(s.lyrics(arg).await?),
        "song" => Arc::new(s.song(arg).await?),
        "search" => Arc::new(s.search(arg, 20).await?),
        "profile" => Arc::new(s.top().await?),
        _ => anyhow::bail!("unknown key {k}"),
    })
}

fn layer_focus(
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

fn song_list(v: &AnyData) -> Option<(&[Song], &str)> {
    [
        v.downcast_ref::<(Album, Vec<Song>)>()
            .map(|(a, s)| (&s[..], a.name.as_ref())),
        v.downcast_ref::<(Playlist, Vec<Song>)>()
            .map(|(p, s)| (&s[..], p.name.as_str())),
        v.downcast_ref::<Page<Song>>()
            .map(|(s, _)| (&s[..], "Songs")),
        v.downcast_ref::<Trio>().map(|(_, _, s)| (&s[..], "Search")),
        v.downcast_ref::<(String, Vec<Song>)>()
            .map(|(n, s)| (&s[..], n.as_str())),
        v.downcast_ref::<Vec<Song>>().map(|s| (&s[..], "Popular")),
        v.downcast_ref::<(Vec<Artist>, Vec<Song>)>()
            .map(|(_, s)| (&s[..], "Top tracks")),
    ]
    .into_iter()
    .flatten()
    .next()
}

fn row32(i: usize) -> u32 {
    u32::try_from(i).expect("queue size")
}

fn shuffle(r: std::ops::Range<usize>, first: usize) -> Vec<u32> {
    let mut o: Vec<u32> = r.map(row32).collect();
    fastrand::shuffle(&mut o);
    if let Some(p) = o.iter().position(|&x| x as usize == first) {
        o.swap(0, p);
    }
    o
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

type Rx = Mutex<Option<UnboundedReceiver<Message>>>;
static CH: LazyLock<(UnboundedSender<Message>, Rx)> = LazyLock::new(|| {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    (tx, Mutex::new(Some(rx)))
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_apply_once_and_only_to_the_original_session() {
        let session = Session::new(crate::api::Server::default());
        let mut app = App {
            session: Some(session.clone()),
            ..Default::default()
        };
        let change = |a: &mut App| {
            a.index += 1;
            Task::none()
        };
        let done = reply(session.clone(), change);
        let _ = app.handle(done.clone());
        let _ = app.handle(done);
        assert_eq!(app.index, 1);
        let late = reply(session.clone(), change);
        app.session = Some(Session::new(session.server));
        let _ = app.handle(late);
        assert_eq!(app.index, 1);
    }

    #[test]
    fn compact_rows_and_recent_covers_follow_the_view() {
        let mut app = test_app();
        app.route = "songs".into();
        let song = |cover: &str| Song {
            id: cover.into(),
            cover: cover.into(),
            ..Default::default()
        };
        let songs = vec![song("c0"), song("")];
        put(&mut app, "songs", (songs, 2usize));
        let has = |a: &App, k: &str| {
            a.covers
                .frame
                .borrow()
                .iter()
                .any(|(id, z)| id == k && *z == 128)
        };
        drop(app.view());
        assert!(has(&app, "c0") && !has(&app, ""));
        let _ = app.handle(Message::Covers);
        drop(app.view());
        assert_eq!(*app.covers.frame.borrow(), app.covers.shown);
        app.cfg.settings.compact = true;
        drop(app.view());
        assert!(app.covers.frame.borrow().is_empty());
        app.cfg.settings.compact = false;
        app.route = "settings".into();
        app.panel = 2;
        app.recent_tab = true;
        app.recent.push(song("recent"));
        drop(app.view());
        assert!(has(&app, "recent"));
        app.recent[0].cover = "recent#1".into();
        drop(app.view());
        let _ = app.handle(Message::Covers);
        app.recent[0].cover = "recent#2".into();
        drop(app.view());
        let _ = app.handle(Message::Covers);
        assert!(app.covers.want.contains(&("recent#2".into(), 128)));
        app.recent
            .extend((1..50).map(|n| song(&format!("past{n}"))));
        drop(app.view());
        assert!(!has(&app, "past49"));
        app.queue_y = 2600.0;
        drop(app.view());
        assert!(has(&app, "past49") && !has(&app, "recent#2"));
    }

    #[test]
    fn the_header_color_keeps_white_text_readable() {
        let color = |parts: &[(u32, [u8; 3])]| {
            let img = ::image::RgbImage::from_fn(64, 64, |x, _| {
                let part = parts.iter().find(|p| x < p.0).expect("a part");
                ::image::Rgb(part.1)
            });
            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, ::image::ImageFormat::Png).unwrap();
            let file = std::path::Path::new("/dev/null/cover");
            let c = decode(png.into_inner().into(), "x", 64, None, file);
            c.unwrap().0.into_rgba8()
        };
        let (yellow, sky) = ([240, 184, 24], [136, 200, 232]);
        assert_eq!(
            color(&[(48, yellow), (64, [216, 48, 56])]),
            [216, 48, 56, 255]
        );
        assert_eq!(color(&[(36, yellow), (64, sky)]), [136, 200, 232, 255]);
        assert_eq!(color(&[(64, yellow)]), [240, 184, 24, 255]);
        use crate::theme::{DEEP, HEAD, limit, pale};
        let near = |c: Color, want: [u8; 3]| {
            let c = c.into_rgba8();
            let off = (0..3).map(|i| c[i].abs_diff(want[i])).max();
            assert!(off <= Some(2), "{c:?} is not {want:?}");
        };
        for (raw, low) in [
            ([232, 8, 16], [101, 0, 0]),
            ([8, 120, 176], [0, 51, 102]),
            ([40, 160, 72], [0, 61, 0]),
            ([88, 144, 144], [0, 59, 59]),
            ([32, 104, 168], [0, 49, 109]),
            ([83; 3], [53; 3]),
            ([48, 56, 40], [48, 56, 40]),
        ] {
            let c = Color::from_rgb8(raw[0], raw[1], raw[2]);
            near(limit(c, HEAD), raw);
            near(limit(c, DEEP), low);
        }
        near(limit(Color::WHITE, HEAD), [153; 3]);
        near(pale(Color::from_rgb8(8, 120, 176)), [143, 214, 255]);
    }

    #[test]
    fn a_lyrics_line_wraps_into_lines_of_almost_equal_width() {
        let wrap = |s, px| crate::theme::balance(s, px, 32.0, iced::font::Weight::Bold);
        let (word, two) = (wrap("silver", 900.0), wrap("silver silver", 900.0));
        assert!(two > 2.0 * word && two < 2.3 * word, "{word} {two}");
        assert_eq!(wrap("silver silver silver silver", two * 1.6), two);
        assert_eq!(wrap("silver silver", word + 1.0), word);
    }

    #[test]
    fn visible_covers_stay_in_memory_over_the_limit() {
        let mut c = Covers::default();
        let image = || image::Handle::from_rgba(1, 1, vec![0; 4]);
        c.shown = (0..5).map(|n| (format!("c{n}#x"), 300)).collect();
        for n in 0..5 {
            c.insert(format!("c{n}#x"), 300, (Color::BLACK, image(), 3 << 20));
        }
        assert!((0..5).all(|n| c.get(&format!("c{n}"), 300).is_some()));
        c.shown.clear();
        c.insert("next".into(), 300, (Color::BLACK, image(), 1));
        assert!(c.bytes <= COVER_CAP && c.get("next", 300).is_some());
    }

    fn put(a: &mut App, key: &str, v: impl Any + Send + Sync) {
        a.cache.insert(key.into(), (Instant::now(), Arc::new(v)));
    }

    fn loaded(a: &mut App, key: &str, v: impl Any + Send + Sync) {
        drop(a.update(Message::Loaded(key.into(), 0, Ok(Arc::new(v)))));
    }

    fn songs(ids: &str) -> Vec<Song> {
        let song = |id: char| Song {
            id: id.to_string().into(),
            ..Default::default()
        };
        ids.chars().map(song).collect()
    }

    fn ids<'a>(songs: impl IntoIterator<Item = &'a Song>) -> String {
        songs.into_iter().map(|s| &*s.id).collect()
    }

    fn playing(a: &App) -> &str {
        &a.current_song().expect("playing").id
    }

    fn test_app() -> App {
        let server = crate::api::Server {
            url: "http://127.0.0.1:9".into(),
            ..Default::default()
        };
        App {
            session: Some(Session::new(server)),
            ..Default::default()
        }
    }

    #[test]
    fn album_previews_and_top_songs_keep_ties_in_catalog_order() {
        let mut a = test_app();
        let songs = (0..24)
            .map(|i| Song {
                id: i.to_string().into(),
                album_id: if i % 2 == 0 { "z" } else { "a" }.into(),
                artist_id: "x".into(),
                play_count: i % 3,
                disc: 2 - i % 4 / 2,
                track: 1,
                ..Default::default()
            })
            .collect();
        let album = Album {
            id: "z".into(),
            cover: "z#art".into(),
            ..Default::default()
        };
        a.catalog = Some(Catalog::new(String::new(), (vec![], vec![album], songs)));
        assert_eq!(a.cover_key("z"), "z#art");
        let page = a.seed("album:z").expect("preview");
        let (_, tracks) = page.downcast_ref::<(Album, Vec<Song>)>().expect("album");
        assert!(tracks.iter().map(|s| s.id.as_ref()).eq([
            "2", "6", "10", "14", "18", "22", "0", "4", "8", "12", "16", "20"
        ]));
        let top = a.local("top:x").expect("top");
        let top = top.downcast_ref::<Vec<Song>>().expect("tracks");
        assert!(
            top.iter()
                .map(|s| s.id.as_ref())
                .eq(["2", "5", "8", "11", "14", "17", "20", "23", "1", "4"])
        );
    }

    async fn drain(a: &mut App, t: Task<Message>, done: impl Fn(&App) -> bool) {
        use iced::futures::StreamExt;
        let mut s = iced_test::runtime::task::into_stream(t).expect("a stream");
        while let Some(x) = s.next().await {
            if let iced_test::runtime::Action::Output(m) = x {
                let _ = a.handle(m);
                if done(a) {
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn a_canceled_edit_releases_the_playlist() {
        let mut a = test_app();
        let edit = |a: &mut App| a.pl_send("p".into(), vec!["s".into()], Vec::new());
        drop(edit(&mut a));
        let t = edit(&mut a);
        let finish = drain(&mut a, t, |a: &App| a.dirty.is_empty());
        tokio::time::timeout(Duration::from_secs(2), finish)
            .await
            .expect("playlist reply");
        assert!(a.dirty.is_empty());
        assert!(
            a.toast
                .is_some_and(|(_, text)| text.contains("earlier playlist change"))
        );
    }

    #[tokio::test]
    async fn a_read_from_before_a_playlist_edit_cannot_replace_it() {
        let mut a = test_app();
        let key = "playlist:p";
        let _ = a.request(key, 0);
        let _ = a.pl_send("p".into(), vec!["s".into()], Vec::new());
        a.dirty.clear();
        loaded(&mut a, key, (Playlist::default(), Vec::<Song>::new()));
        assert!(!a.cache.contains_key(key));
        assert!(a.pending.contains("playlist:p#0"));
    }

    #[tokio::test]
    async fn only_pending_queue_changes_need_a_save_before_playback() {
        let mut a = test_app();
        assert!(iced_test::runtime::task::into_stream(a.save_queue()).is_none());
        a.queue = vec![Song {
            id: "restored".into(),
            duration: 80.,
            ..Default::default()
        }]
        .into();
        let wait = a.update(Message::Seek(35.0));
        assert_eq!(a.position, 35.0);
        let old = a.save_queue();
        assert!(a.save_stop.is_none());
        tokio::time::timeout(Duration::from_secs(1), drain(&mut a, wait, |_| false))
            .await
            .expect("the old timer stops");
        let _ = a.update(Message::Toggle);
        a.save_dirty = false;
        let _ = a.update(Message::Next(false));
        assert!(iced_test::runtime::task::into_stream(a.save_queue()).is_some());
        let _ = a.q_clear();
        let clear = a.save_queue();
        *a.save_lock().lock().await = a.save_seq;
        drain(&mut a, old, |_| false).await;
        assert!(a.toast.is_none() && a.save_dirty);
        drain(&mut a, clear, |_| false).await;
        assert!(a.toast.is_none() && !a.save_dirty);
        assert!(iced_test::runtime::task::into_stream(a.save_queue()).is_none());
    }

    #[tokio::test]
    async fn failed_scrobbles_do_not_count() {
        let mut a = test_app();
        let song = Song {
            id: "a".into(),
            duration: 60.0,
            ..Default::default()
        };
        let _ = a.update(Message::Play(vec![song], 0, "t".into()));
        a.heard = 60.0;
        let sent = a.listen(false);
        assert_eq!(a.plays["a"], 1);
        drain(&mut a, sent, |_| false).await;
        assert!(a.toast.is_some() && a.plays["a"] == 0);
    }

    #[tokio::test]
    async fn liked_and_playlist_edits_keep_the_playing_snapshot() {
        let mut a = test_app();
        let song = |id: &str| Song {
            id: id.into(),
            title: id.into(),
            starred: true,
            duration: 15.0,
            ..Default::default()
        };
        let lib = Lib {
            songs: Arc::new(vec![song("b"), song("a")]),
            ..Default::default()
        };
        put(&mut a, "lib", lib);
        let _ = a.update(Message::Nav("liked".into()));
        let _ = a.update(Message::PlayAt("liked".into(), 1));
        assert!(std::ptr::eq(
            &a.queue[1],
            &a.data::<Lib>("lib").expect("library").songs[1]
        ));
        let duration = |a: &App| {
            drop(a.view());
            a.data::<Lib>("lib")
                .expect("library")
                .duration
                .get()
                .copied()
        };
        assert_eq!(duration(&a), Some(30.0));
        let _ = a.update(Message::Star(2, vec!["a".into()], false));
        assert_eq!(a.songs_of("liked").expect("liked").0.len(), 1);
        assert_eq!(duration(&a), Some(15.0));
        let _ = a.update(Message::Star(1, vec!["a".into()], true));
        assert_eq!(a.star_state(1, "a"), Some(true));
        assert_eq!(a.star_state(2, "a"), Some(false));
        assert_eq!(a.star_state(0, "a"), None);
        assert_eq!(playing(&a), "a");
        let key = "playlist:p";
        let p = Playlist {
            id: "p".into(),
            name: "Mix".into(),
            ..Default::default()
        };
        let page = (p, vec![song("b"), song("a"), song("b")]);
        put(&mut a, key, page);
        let _ = a.update(Message::Nav(key.into()));
        a.pl_sort = 1;
        let _ = a.update(Message::Noop);
        let _ = a.update(Message::PlayAt(key.into(), 2));
        let rows = a.songs_of(key).expect("playlist").0;
        assert!(std::ptr::eq(&a.queue[2], rows.at(2)));
        assert!(a.queue.is_row(2, &rows, 2) && !a.queue.is_row(2, &rows, 1));
        assert_eq!((a.index, a.source.as_str()), (2, "Mix"));
        let _ = a.update(Message::PlRemove(vec![(0, "b".into())]));
        assert_eq!(a.songs_of(key).expect("playlist").0.len(), 2);
        assert_eq!(ids(a.queue.iter()), "abb");
        let _ = a.update(Message::Queue(vec![song("x")], false));
        let _ = a.update(Message::QDel(1));
        assert_eq!(ids(a.queue.iter()), "abx");
        assert_eq!(playing(&a), "b");
        let _ = a.update(Message::PlayAt(key.into(), 1));
        let _ = a.update(Message::QDel(0));
        let rows = a.songs_of(key).expect("playlist").0;
        assert!(a.queue.is_row(0, &rows, 1) && !a.queue.is_row(0, &rows, 0));
        let mut q = Queue::from(vec![song("a"), song("b"), song("b")]);
        let saved = q.clone();
        q.insert(1, vec![song("x")]);
        q.remove(2);
        assert!(std::ptr::eq(&saved[2], &q[2]));
        assert_eq!(ids(q.iter()), "axb");
    }

    #[tokio::test]
    async fn catalog_pages_share_tracks_and_keep_display_order() {
        let song = |id: &str, title: &str| Song {
            id: id.into(),
            title: title.into(),
            duration: 60.0,
            ..Default::default()
        };
        let mut a = test_app();
        let pl = Playlist {
            id: "p".into(),
            changed: "v1".into(),
            ..Default::default()
        };
        let lib = Lib {
            playlists: vec![pl],
            ..Default::default()
        };
        put(&mut a, "lib", lib);
        let entries = ["b", "a", "b"].map(Arc::from).into();
        let lists = Lists::from([("p".into(), ("v1".into(), entries))]);
        put(&mut a, "lists", lists);
        let songs = vec![song("a", "Z"), song("b", "A"), song("c", "A")];
        a.catalog = Some(Catalog::new("scan".into(), (vec![], vec![], songs)));
        let _ = a.update(Message::Nav("songs".into()));
        let first = a.songs_of("songs").expect("songs").0.at(0);
        let b = &a.catalog.as_ref().expect("catalog").data.2[1];
        assert!(std::ptr::eq(first, b));
        loaded(&mut a, "songs", (Vec::<Song>::new(), 0usize));
        let _ = a.update(Message::PlayAt("songs".into(), 1));
        assert_eq!(ids(a.queue.iter()), "bca");
        assert_eq!(playing(&a), "c");
        assert!(std::ptr::eq(
            &a.queue[1],
            &a.catalog.as_ref().expect("catalog").data.2[2]
        ));
        let saved = a.queue.clone();
        let _ = a.update(Message::Queue(vec![song("d", "D"), song("e", "E")], true));
        let _ = a.update(Message::QDel(2));
        assert_eq!(ids(a.queue.iter()), "bcea");
        assert_eq!(ids(saved.iter()), "bca");
        a.qmove = Some((3, 2));
        let _ = a.q_drop();
        assert_eq!(a.queue[2].id.as_ref(), "a");
        let _ = a.update(Message::QDel(0));
        assert_eq!(playing(&a), "c");
        a.cfg.settings.queue_skip = "A".into();
        let _ = a.update(Message::PlayAt("songs".into(), 2));
        assert_eq!(a.queue.len(), 1);
        assert_eq!(a.queue[0].id.as_ref(), "a");
        a.cfg.settings.queue_skip.clear();
        let _ = a.update(Message::PlayCtx("songs".into(), 0));
        assert_eq!(a.queue.len(), 3);
        let _ = a.update(Message::Nav("playlist:p".into()));
        let rows = a.songs_of("playlist:p").expect("playlist").0;
        assert_eq!(ids(rows.iter()), "bab");
        let key = "playlist:p";
        let old = a.cache[key].1.clone();
        let lib = a.data::<Lib>("lib").expect("library").clone();
        a.sel = Some((key.into(), 2));
        a.picked.insert(2);
        loaded(&mut a, "lib", lib.clone());
        assert!(Arc::ptr_eq(&old, &a.cache[key].1));
        assert!(a.picked.contains(&2));
        let mut changed = lib.clone();
        changed.playlists[0].changed = "v2".into();
        loaded(&mut a, "lib", changed);
        assert!(!a.cache.contains_key(key) && a.pending.contains("playlist:p#0"));
        assert!(a.picked.is_empty());
        a.pending.remove("playlist:p#0");
        a.asked.remove(key);
        loaded(&mut a, "lib", lib);
        let dest = Playlist {
            id: "dest".into(),
            ..Default::default()
        };
        a.edit::<Lib>("lib", |l| l.playlists.push(dest.clone()));
        let copy = || Message::AddCtx("playlist:p".into(), "dest".into());
        let _ = a.update(copy());
        let p = a.playlist("dest").expect("destination");
        assert_eq!((p.song_count, p.duration), (3, 180.0));
        let key = "playlist:dest";
        assert!(!a.cache.contains_key(key) && !a.dirty[key].1);
        put(&mut a, key, (dest, Vec::<Song>::new()));
        let _ = a.update(copy());
        let rows = a.songs_of(key).expect("destination").0;
        assert_eq!(ids(rows.iter()), "bab");
        let old = a.cache["playlist:p"].1.clone();
        drop(a.refresh_pages(true));
        assert!(!Arc::ptr_eq(&old, &a.cache["playlist:p"].1));
        let _ = a.type_search("Z".into(), 1, false);
        assert_eq!(
            crate::pages::add_songs(&a)
                .next()
                .expect("local match")
                .id
                .as_ref(),
            "a"
        );
        assert!(!a.pending.contains("search:Z#0"));
        let _ = a.type_search("Z".into(), 0, false);
        assert_eq!(a.route, "search:Z");
        loaded(&mut a, "search:Z", Trio::default());
        let kept = a.data::<Trio>("search:Z").expect("local match kept");
        assert_eq!(kept.2.first().expect("a song").id.as_ref(), "a");
        let current = a.current_song().expect("playing").clone();
        let id = current.id.clone();
        a.starred.insert(id.clone(), false);
        let lib = Lib {
            songs: Arc::new(vec![current]),
            ..Default::default()
        };
        loaded(&mut a, "lib", lib);
        let track = a.current_song().expect("playing");
        assert!(a.is_starred(&id, track.starred));
        assert_eq!(a.star_state(1, &id), Some(false));
        assert!(std::ptr::eq(
            track,
            a.catalog
                .as_ref()
                .expect("catalog")
                .song(&id)
                .expect("song")
        ));
        loaded(&mut a, "lib", Lib::default());
        assert!(!a.is_starred(&id, true));
    }

    #[tokio::test]
    async fn failed_likes_keep_library_order_and_ignore_stale_song_flags() {
        let mut a = test_app();
        let ids = ["a", "b", "c"];
        let liked = ids.map(|id| serde_json::json!({"id": id, "starred": true}));
        let lib: Lib = serde_json::from_value(
            serde_json::json!({"songs": liked, "artists": liked, "albums": liked}),
        )
        .expect("liked items");
        put(&mut a, "lib", lib);
        put(&mut a, "songs", (songs("bd"), 2usize));
        for m in [
            Message::Star(2, ["b", "d", "b"].map(Arc::from).into(), true),
            Message::Star(2, vec!["b".into()], false),
            Message::Star(1, vec!["b".into()], false),
            Message::Star(0, vec!["b".into()], false),
            Message::Star(2, ["a", "c"].map(Arc::from).into(), false),
            Message::Star(2, ids.map(Arc::from).into(), false),
        ] {
            a.toast = None;
            let t = a.update(m);
            drain(&mut a, t, |_| false).await;
            assert!(a.toast.is_some());
            let l = a.data::<Lib>("lib").expect("library");
            assert!(l.songs.iter().map(|x| x.id.as_ref()).eq(ids));
            assert!(l.albums.iter().map(|x| x.id.as_ref()).eq(ids));
            assert!(l.artists.iter().map(|x| &*x.id).eq(ids));
            assert!(a.is_starred("b", true) && !a.is_starred("d", false));
        }
        for (id, on) in [("d", true), ("b", false)] {
            let toggles = [on, !on].map(|on| a.update(Message::Star(2, vec![id.into()], on)));
            let rates = [3, 5].map(|n| a.update(Message::Rate(id.into(), n)));
            drain(
                &mut a,
                Task::batch(toggles.into_iter().chain(rates)),
                |_| false,
            )
            .await;
            assert_eq!(a.is_starred(id, !on), !on);
            assert!(a.ratings.is_empty() && a.busy.is_empty());
        }
    }

    fn playlist_app(rules: serde_json::Value) -> App {
        let mut a = test_app();
        let p = Playlist {
            id: "p".into(),
            name: "Mix".into(),
            ..Default::default()
        };
        let lib = Lib {
            playlists: vec![Playlist { rules, ..p.clone() }],
            ..Default::default()
        };
        let key = "playlist:p".to_string();
        put(&mut a, "lib", lib);
        put(&mut a, &key, (p, songs("abc")));
        let _ = a.nav(key);
        a
    }

    fn rows(a: &App) -> String {
        ids(a.songs_of("playlist:p").expect("playlist").0.iter())
    }

    #[tokio::test]
    async fn smart_playlists_keep_their_songs() {
        for (rules, left) in [(serde_json::json!({"all": []}), "abc"), (().into(), "")] {
            let mut a = playlist_app(rules);
            let _ = a.update(Message::RowMenu("playlist:p".into(), 0));
            let kind = &a.menu.as_ref().expect("a menu").kind;
            assert_eq!(matches!(kind, MenuKind::Song(_, Some(_))), left.is_empty());
            let _ = a.update(Message::MenuClose);
            let _ = a.update(Message::SelectAll);
            let _ = a.update(Message::DeleteSel);
            assert_eq!(rows(&a), left);
        }
        let mut a = playlist_app(().into());
        let _ = a.update(Message::RowMenu("playlist:p".into(), 1));
        let menu = a.menu.take().expect("a menu").kind;
        a.edit::<(Playlist, Vec<Song>)>("playlist:p", |p| drop(p.1.remove(0)));
        let MenuKind::Song(_, Some((_, remove))) = menu else {
            panic!("no remove item");
        };
        let _ = a.update(remove);
        assert_eq!(rows(&a), "bc");
    }

    #[tokio::test]
    async fn failed_playlist_changes_keep_the_library() {
        for m in [
            Message::PlDel("p".into()),
            Message::Edit("p".into(), "New".into(), String::new(), true),
            Message::Edit("p".into(), " ".into(), String::new(), true),
            Message::PlRemove(vec![(0, "a".into())]),
            Message::PlAdd("p".into(), vec!["d".into()]),
        ] {
            let mut a = playlist_app(().into());
            let t = a.update(m);
            drain(&mut a, t, |a| a.writes == 0).await;
            let l = a.data::<Lib>("lib").expect("the library");
            assert!(l.playlists.iter().map(|p| p.name.as_str()).eq(["Mix"]));
            assert_eq!(rows(&a), "abc");
        }
    }

    #[tokio::test]
    async fn stations_have_no_restart_and_no_place_in_playlists() {
        let mut a = test_app();
        let mut v = songs("ab");
        v[1].url = "http://127.0.0.1:9/radio".into();
        let _ = a.update(Message::Play(v, 1, String::new()));
        a.position = 9.0;
        let _ = a.update(Message::Prev);
        assert_eq!(playing(&a), "a");
        assert_eq!(ids(crate::pages::add_songs(&a)), "a");
    }

    #[tokio::test]
    async fn a_library_load_keeps_unchanged_playlists_without_an_index() {
        let mut a = test_app();
        let key = "playlist:p";
        let page = |changed: &str| {
            let p = Playlist {
                id: "p".into(),
                changed: changed.into(),
                ..Default::default()
            };
            (p, vec![Song::default()])
        };
        let load = |a: &mut App, changed: &str| {
            let lib = Lib {
                playlists: vec![page(changed).0],
                ..Default::default()
            };
            loaded(a, "lib", lib);
        };
        for (changed, again) in [("v1", false), ("", true)] {
            put(&mut a, key, page(changed));
            let _ = a.update(Message::Nav(key.into()));
            load(&mut a, changed);
            assert!(a.cache.contains_key(key), "{changed}");
            assert_eq!(a.pending.remove("playlist:p#0"), again);
            load(&mut a, "v2");
            assert!(!a.cache.contains_key(key) && a.pending.remove("playlist:p#0"));
        }
    }

    #[test]
    fn blocking_work_at_quit_does_not_panic() {
        use iced::futures::FutureExt;
        let rt = tokio::runtime::Runtime::new().expect("a runtime");
        let handle = rt.handle().clone();
        rt.shutdown_background();
        let _runtime = handle.enter();
        assert!(off(|| ()).now_or_never().is_none());
    }

    #[tokio::test]
    async fn the_sleep_timer_stops_playback() {
        let mut a = test_app();
        let _ = a.update(Message::Play(songs("abc"), 0, String::new()));
        let old = a.sleep(Some(1));
        let stop = a.sleep(Some(2));
        drain(&mut a, old, |_| false).await;
        assert!(a.playing, "The old timer stopped playback.");
        drain(&mut a, stop, |_| false).await;
        assert!(!a.playing && a.loaded && a.sleep.is_none());
        let _ = a.update(Message::Toggle);
        let _ = a.sleep(Some(0));
        let n = a.player.as_ref().map_or(0, |p| p.plays());
        let _ = a.audio(n, navify_audio::Event::Ended);
        assert!(!a.playing && a.sleep.is_none());
        assert_eq!((playing(&a), a.position), ("b", 0.0));
        let _ = a.update(Message::Toggle);
        assert!(a.playing);
    }

    #[tokio::test]
    async fn a_removed_song_does_not_play_after_a_late_start_event() {
        let mut a = test_app();
        let _ = a.update(Message::Play(songs("abc"), 0, String::new()));
        let _ = a.update(Message::QDel(1));
        let n = a.player.as_ref().map_or(0, |p| p.plays());
        let _ = a.audio(n, navify_audio::Event::Started("b".into()));
        assert_eq!(playing(&a), "c");
    }

    #[tokio::test]
    async fn an_album_from_the_index_stays_after_a_failed_load() {
        let mut a = test_app();
        let album = serde_json::json!([{"id": "x", "name": "X"}]);
        let songs = serde_json::json!([{"id": "s", "albumId": "x"}]);
        let parse = crate::api::parse::<Vec<Song>>(songs);
        let data = (
            Vec::new(),
            crate::api::parse(album).expect("albums"),
            parse.expect("songs"),
        );
        a.catalog = Some(Catalog::new(String::new(), data));
        let _ = a.nav("album:x".into());
        let _ = a.update(Message::Loaded("album:x".into(), 0, Err("down".into())));
        let page = a.data::<(Album, Vec<Song>)>("album:x");
        assert!(page.is_some_and(|p| p.1.len() == 1) && a.toast.is_some());
    }

    #[tokio::test]
    async fn a_restored_queue_waits_for_the_last_save() {
        use std::io::{Read, Write};
        let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut a = test_app();
        let url = format!("http://{}", srv.local_addr().expect("address"));
        let server = crate::api::Server {
            id: "x".into(),
            url,
            ..Default::default()
        };
        a.cfg.servers = vec![server.clone()];
        a.session = Some(Session::new(server));
        let saved = Arc::new(AtomicBool::new(false));
        std::thread::spawn(move || {
            for s in srv.incoming() {
                let (mut s, saved) = (s.expect("client"), saved.clone());
                std::thread::spawn(move || {
                    let mut buf = [0; 4096];
                    let n = s.read(&mut buf).expect("request");
                    let head = String::from_utf8_lossy(&buf[..n]);
                    if head.contains("savePlayQueue") {
                        std::thread::sleep(Duration::from_millis(300));
                        saved.store(true, Relaxed);
                    }
                    let id = ["old", "new"][usize::from(saved.load(Relaxed))];
                    let body = format!(
                        r#"{{"subsonic-response":{{"status":"ok","playQueue":{{"entry":[{{"id":"{id}"}}],"current":"{id}"}}}}}}"#
                    );
                    let n = body.len();
                    let head =
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json";
                    write!(s, "{head}\r\nContent-Length: {n}\r\n\r\n{body}").expect("reply");
                });
            }
        });
        let song = Song {
            id: "new".into(),
            ..Default::default()
        };
        a.queue = vec![song].into();
        a.save_dirty = true;
        let t = a.update(Message::UseServer("x".into()));
        let work = drain(&mut a, t, |a| !a.queue.is_empty());
        tokio::time::timeout(Duration::from_secs(5), work)
            .await
            .expect("a queue");
        assert_eq!(&*a.queue[0].id, "new");
    }

    #[tokio::test]
    async fn an_expired_session_during_play_causes_a_new_login() {
        use std::io::{Read, Write};
        let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut a = test_app();
        a.session = Some(Session::new(crate::api::Server {
            url: format!("http://{}", srv.local_addr().expect("address")),
            native: true,
            ..Default::default()
        }));
        std::thread::spawn(move || {
            for s in srv.incoming() {
                let mut s = s.expect("client");
                let _ = s.read(&mut [0; 4096]).expect("request");
                let head = "HTTP/1.1 401 Unauthorized\r\nConnection: close";
                write!(s, "{head}\r\nContent-Length: 0\r\n\r\n").expect("reply");
            }
        });
        a.route = "songs:frequent".into();
        let then = |_: &mut App, _, _| Task::none();
        let t = a.load_songs(a.route.clone(), true, "", "Could not play.", then);
        let work = drain(&mut a, t, |a| a.toast.is_some());
        tokio::time::timeout(Duration::from_secs(5), work)
            .await
            .expect("a reply");
        assert_eq!(a.expired.0, ["songs:frequent"]);
    }
}
