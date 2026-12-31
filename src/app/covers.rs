use std::io::Write;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use iced::futures::{StreamExt, stream};
use tokio::sync::Semaphore;

use super::*;

pub(super) const COVER_CAP: usize = 8 * 1024 * 1024;
pub(super) const COVER_IDLE_CAP: usize = 1024 * 1024;
const MAX_COLORS: usize = 4096;
pub(super) const SIZES: [u32; 4] = [128, 192, 300, LARGE];
pub const LARGE: u32 = 640;
const LARGE_AHEAD: usize = 200;
pub(super) const MEDIA_ART: f32 = 56.0;

type Visible = Mutex<HashMap<String, String>>;
type CoverId = (String, u32);
type Cover = (CoverId, Result<Decoded, String>);
type Images = Vec<Cover>;
type Slot = (u64, image::Handle, usize);

#[derive(Default)]
struct Entry(String, [Option<Box<Slot>>; 4], Option<Color>);

#[derive(Default)]
pub struct Covers {
    map: HashMap<String, Entry>,
    bytes: usize,
    tick: u64,
    touched: Option<Instant>,
    pub(super) want: HashSet<CoverId>,
    pub(super) failed: HashSet<String>,
    pub wait: bool,
    pub(super) disk_reads: usize,
    pub(super) frame: RefCell<Vec<CoverId>>,
    pub(super) shown: Vec<CoverId>,
    pub(super) visible: Arc<Visible>,
}

fn bare(id: &str) -> &str {
    id.split_once('#').map_or(id, |x| x.0)
}

fn crop_of(id: &str) -> Option<&str> {
    crate::api::crop(id).map(|(_, url)| url)
}

fn superseded(id: &str, current: Option<&String>) -> bool {
    id.contains('#') && current.is_some_and(|k| k.contains('#') && *k != id)
}

fn is_gone(visible: &Visible, id: &str) -> bool {
    let visible = visible.lock().expect("cover set");
    let current = visible.get(bare(id));
    current.is_none() || superseded(id, current)
}

fn slot(size: u32) -> usize {
    SIZES.iter().position(|&b| b == size).expect("cover bucket")
}

pub(super) fn larger_first(size: u32) -> impl Iterator<Item = u32> {
    let (smaller, larger) = SIZES.split_at(slot(size));
    larger.iter().chain(smaller.iter().rev()).copied()
}

impl Covers {
    pub(crate) fn loading(&self) -> bool {
        let missing = |(id, size): &CoverId| self.get(id, *size).is_none();
        self.disk_reads > 0 || self.frame.borrow().iter().any(missing)
    }

    fn entry(&self, id: &str) -> Option<&Entry> {
        let id = bare(id);
        self.map.get(id).or_else(|| {
            let url = crop_of(id)?;
            let mut crops = self.map.iter().filter(|(k, _)| crop_of(k) == Some(url));
            crops.next().map(|(_, entry)| entry)
        })
    }

    pub(super) fn get(&self, id: &str, size: u32) -> Option<image::Handle> {
        let slots = self.entry(id)?.1.iter().zip(SIZES);
        let images = slots.filter_map(|(slot, px)| Some((px.abs_diff(size), slot.as_ref()?)));
        images.min_by_key(|x| x.0).map(|x| x.1.1.clone())
    }

    pub fn color(&self, id: &str) -> Option<Color> {
        self.entry(id)?.2
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn insert(&mut self, id: String, size: u32, (color, image, bytes): Decoded) {
        let (id, hash) = id.split_once('#').unwrap_or((&id, ""));
        let sum = |e: &Entry| e.1.iter().flatten().map(|s| s.2).sum::<usize>();
        if let Some(url) = crop_of(id) {
            let shown = |k: &str| self.shown.iter().any(|(id, _)| bare(id) == k);
            self.map.retain(|k, e| {
                let keep = k == id || crop_of(k) != Some(url) || shown(k);
                self.bytes -= if keep { 0 } else { sum(e) };
                keep
            });
        }
        self.tick += 1;
        self.touched = Some(Instant::now());
        let entry = self.map.entry(id.to_string()).or_default();
        if hash.is_empty() && !entry.0.is_empty() {
            return;
        }
        if !hash.is_empty() && entry.0 != hash {
            self.bytes -= sum(entry);
            (entry.1, entry.0, entry.2) = (Default::default(), hash.into(), None);
        }
        entry.2 = color.or(entry.2);
        let old = entry.1[slot(size)].replace(Box::new((self.tick, image, bytes)));
        self.bytes = self.bytes + bytes - old.map_or(0, |s| s.2);
        self.trim(COVER_CAP);
    }

    pub(super) fn stale(&self, now: Instant) -> bool {
        let old = |at| now.saturating_duration_since(at) >= STALE;
        self.bytes > COVER_IDLE_CAP && self.touched.is_some_and(old)
    }

    pub(super) fn trim(&mut self, cap: usize) {
        if cap <= COVER_IDLE_CAP {
            self.touched = None;
        }
        if self.bytes <= cap {
            return;
        }
        let frame = self.frame.borrow();
        let shared = |id| crop_of(id).unwrap_or(id);
        let kept: HashSet<&str> = self
            .shown
            .iter()
            .chain(frame.iter())
            .map(|(id, _)| shared(bare(id)))
            .collect();
        let entries = self.map.iter_mut().filter(|e| !kept.contains(shared(e.0)));
        let slots = entries.flat_map(|(_, entry)| &mut entry.1);
        let mut full: Vec<_> = slots.filter_map(|s| Some((s.as_ref()?.0, s))).collect();
        full.sort_unstable_by_key(|(used, _)| *used);
        for (_, slot) in full {
            if self.bytes <= cap {
                break;
            }
            self.bytes -= slot.take().map_or(0, |s| s.2);
        }
        self.map.retain(|_, e| e.1.iter().any(Option::is_some));
        shrink(&mut self.map);
    }
}

pub(super) static COLORS: LazyLock<Mutex<(PathBuf, HashMap<String, Color>)>> =
    LazyLock::new(Default::default);

fn colors(file: &Path) -> std::sync::MutexGuard<'_, (PathBuf, HashMap<String, Color>)> {
    let mut colors = COLORS.lock().expect("color lock");
    if colors.0 != file {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        if text.len() > 1 << 20 {
            let _ = std::fs::remove_file(file);
        }
        let parse = |line: &str| {
            let (id, color) = line.strip_suffix('\n')?.rsplit_once(' ')?;
            let [_, r, g, b] = u32::from_str_radix(color, 16).ok()?.to_be_bytes();
            Some((id.to_string(), Color::from_rgb8(r, g, b)))
        };
        let mut map = HashMap::new();
        for (id, c) in text.split_inclusive('\n').rev().filter_map(parse) {
            if map.len() >= MAX_COLORS {
                break;
            }
            map.entry(id).or_insert(c);
        }
        *colors = (file.to_path_buf(), map);
    }
    colors
}

async fn decode_one(s: Session, (key, raw): (CoverId, Bytes)) -> Cover {
    static DECODE: Semaphore = Semaphore::const_new(4);
    let _permit = DECODE.acquire().await.expect("decode semaphore");
    off(move || {
        let (id, size) = &key;
        let file = s.cover_file("", 0).with_file_name("colors");
        let known = colors(&file).1.get(id).copied();
        let cover = decode(raw, id, *size, known, &s.cover_file(id, *size)).inspect_err(|_| {
            SIZES
                .iter()
                .for_each(|&sz| _ = std::fs::remove_file(s.cover_file(id, sz)));
        });
        if known.is_none()
            && let Ok((Some(color), ..)) = &cover
        {
            let mut map = colors(&file);
            if !map.1.contains_key(id) {
                if map.1.len() >= MAX_COLORS {
                    map.1.clear();
                }
                map.1.insert(id.clone(), *color);
                let [r, g, b, _] = color.into_rgba8();
                let _ = file.parent().map(std::fs::create_dir_all);
                let opts = std::fs::File::options()
                    .create(true)
                    .append(true)
                    .open(&file);
                let _ = opts.and_then(|mut f| writeln!(f, "{id} {r:02x}{g:02x}{b:02x}"));
            }
        }
        (key, cover)
    })
    .await
}

async fn fetch_cover(s: Session, key: CoverId, vis: Option<Arc<Visible>>) -> (Images, bool, bool) {
    static NET: Semaphore = Semaphore::const_new(16);
    let gone = || vis.as_ref().is_some_and(|v| is_gone(v, &key.0));
    let skip = || (vec![(key.clone(), Err(String::new()))], false, false);
    if gone() {
        return skip();
    }
    let net = NET.acquire().await.expect("the cover semaphore is open");
    if gone() {
        return skip();
    }
    let res = s.cover(&key.0, key.1).await;
    drop(net);
    match res {
        Ok(_) if gone() => skip(),
        Ok(raw) => {
            let d = decode_one(s, (key, raw)).await;
            let silent = d.1.is_err();
            (vec![d], false, silent)
        }
        Err(e) => {
            let off = error_kind(&e) == Some(std::io::ErrorKind::NotConnected);
            let msg = e.to_string();
            let msgs = ["HTTP 404", "did not return a cover", "empty cover"];
            let silent = msgs.iter().any(|p| msg.contains(p));
            (vec![(key, Err(msg))], off, silent)
        }
    }
}

type ReadBatch = (
    Images,
    Vec<(CoverId, Bytes)>,
    Images,
    Vec<(CoverId, bool)>,
    HashMap<CoverId, bool>,
);

fn read_cached(s: &Session, wanted: Vec<(CoverId, bool)>, vis: Option<&Visible>) -> ReadBatch {
    let asked: HashMap<CoverId, bool> = wanted.iter().cloned().collect();
    let (mut files, mut skipped, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    for ((id, size), shown) in wanted {
        if shown && vis.is_some_and(|v| is_gone(v, &id)) {
            skipped.push(((id, size), Err(String::new())));
            continue;
        }
        let file = larger_first(size).find_map(|found| {
            let raw = std::fs::read(s.cover_file(&id, found)).ok()?;
            (!raw.is_empty()).then_some((found, raw))
        });
        let found = file.as_ref().map_or(0, |f| f.0);
        let small = size == SIZES[0] && found == crate::api::THUMB;
        let store = either(small, found, found.min(size));
        files.extend(file.map(|(_, raw)| ((id.clone(), store), Bytes::from(raw))));
        if found < size {
            missing.push(((id, size), shown));
        }
    }
    let (mut covers, mut slow) = (Vec::new(), Vec::new());
    if !files.is_empty() {
        let file = s.cover_file("", 0).with_file_name("colors");
        let map = colors(&file);
        let known: Vec<_> = files
            .iter()
            .map(|((id, _), _)| map.1.get(id).copied())
            .collect();
        drop(map);
        for ((key, raw), color) in files.into_iter().zip(known) {
            match fast_decode(&raw, &key.0, key.1, color) {
                Some(decoded) => covers.push((key, Ok(decoded))),
                None => slow.push((key, raw)),
            }
        }
    }
    (covers, slow, skipped, missing, asked)
}

async fn finish_slow(
    s: Session,
    slow: Vec<(CoverId, Bytes)>,
    mut asked: HashMap<CoverId, bool>,
    mut missing: Vec<(CoverId, bool)>,
) -> (Images, Vec<(CoverId, bool)>) {
    if slow.is_empty() {
        return (Vec::new(), missing);
    }
    let jobs = slow.into_iter().map(|i| decode_one(s.clone(), i));
    let mut decoded: Images = stream::iter(jobs).buffer_unordered(4).collect().await;
    for (k, _) in decoded.extract_if(.., |c| c.1.is_err()) {
        let small = (k.1 == crate::api::THUMB).then(|| (k.0.clone(), SIZES[0]));
        let hit = asked.remove_entry(&k);
        missing.extend(hit.or_else(|| asked.remove_entry(&small?)));
    }
    (decoded, missing)
}

impl App {
    pub fn bucket(&self, px: f32) -> u32 {
        let need = px * self.cfg.settings.zoom * self.window.scale.unwrap_or(1.0);
        let size = SIZES.into_iter().find(|&size| size as f32 >= need);
        size.unwrap_or(LARGE)
    }

    pub(super) fn cover_key<'a>(&'a self, id: &'a str) -> &'a str {
        let raw = id.contains('#') || id.starts_with("o:") || id.starts_with("w:");
        if raw || crate::api::crop(id).is_some() {
            return id;
        }
        let album = self.catalog.as_ref().and_then(|c| c.album(id));
        album.map_or(id, |a| &*a.cover)
    }

    pub(crate) fn image(&self, id: &str, size: u32) -> Option<image::Handle> {
        let id = self.cover_key(id);
        let b = bare(id);
        (!b.is_empty() && !b.ends_with(':')).then_some(())?;
        self.covers.frame.borrow_mut().push((id.into(), size));
        self.covers.get(id, size)
    }

    pub(super) fn prefetch(&mut self) -> Effect {
        self.prefetch.is_none().then_some(())?;
        let (s, data) = (self.session.clone()?, self.catalog.as_ref()?.data.clone());
        let id = s.server.id.clone();
        let home = self.data::<Home>("home").into_iter().flatten().flatten();
        let mut near: Vec<_> = home.map(|a| &a.cover).collect();
        if let Some(lib) = self.data::<Lib>("lib") {
            near.extend(lib.playlists.iter().map(|p| &p.cover));
            near.extend(lib.artists.iter().map(|a| &a.cover));
            near.extend(lib.albums.iter().map(|a| &a.cover));
        }
        let near = near.into_iter().take(LARGE_AHEAD);
        let near: Vec<Arc<str>> = near.map(|c| self.cover_key(c).into()).collect();
        let missing = off(move || {
            let dir = crate::api::cache_dir("covers").join(id);
            let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
            let names = entries.filter_map(|e| e.file_name().into_string().ok());
            let mut seen: HashSet<_> = names.collect();
            let thumbs = data.0.iter().map(|a| &a.cover);
            let thumbs = thumbs.chain(data.1.iter().map(|a| &a.cover));
            let covers = near.iter().map(|c| (c, LARGE));
            let covers = covers.chain(thumbs.map(|c| (c, crate::api::THUMB)));
            let need = |(c, size): &(&Arc<str>, u32)| {
                !c.is_empty() && seen.insert(crate::api::cover_name(c, *size))
            };
            let covers = covers.filter(need).map(|(c, size)| (c.clone(), size));
            covers.collect::<Vec<_>>()
        });
        let load = async move {
            let download = async |(id, size): (Arc<str>, u32)| drop(s.cover(&id, size).await);
            let covers = stream::iter(missing.await);
            covers.for_each_concurrent(16, download).await;
            crate::api::trim();
        };
        let load = Task::perform(load, |()| act(|a| a.prefetch = None));
        Some(stoppable(load, &mut self.prefetch))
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

    pub(crate) fn show_covers(&mut self) -> Effect {
        self.session.as_ref().filter(|_| !self.hidden)?;
        let ids = self.covers.frame.take();
        let mut visible = self.covers.visible.lock().expect("cover set");
        visible.clear();
        for (id, _) in &ids {
            let key = visible.entry(bare(id).into()).or_insert_with(|| id.clone());
            if !key.contains('#') && id.contains('#') {
                key.clone_from(id);
            }
        }
        drop(visible);
        let load = self.want_covers(&ids);
        self.covers.shown = ids;
        self.covers.wait &= self.covers.disk_reads > 0;
        load
    }

    pub(super) fn preload_home(&mut self) -> Effect {
        (!self.hidden && self.route == "home" && self.session.is_some()).then_some(())?;
        let mut ids = Vec::new();
        let mut push = |id: &str, size: u32| {
            let key = self.cover_key(id);
            let b = bare(key);
            if !b.is_empty() && !b.ends_with(':') {
                ids.push((key.to_owned(), size));
            }
        };
        let playlists = self
            .data::<Lib>("lib")
            .map_or(&[][..], |l| l.playlists.as_slice());
        if let Some(home) = self.data::<Home>("home") {
            let recent = &home[0];
            recent
                .first()
                .into_iter()
                .for_each(|a| push(&a.cover, LARGE));
            let room = self.main_w() - 80.0;
            let cols = either(room >= 720.0, 4, 2);
            let tile_w = ((room - 12.0 * (cols - 1) as f32) / cols as f32).floor();
            let (tile_h, gap) = match tile_w {
                400.0.. => (80.0, 12.0),
                280.0.. => (64.0, 12.0),
                _ => (48.0, 8.0),
            };
            let tile_bucket = self.bucket(tile_h);
            let tile_covers = playlists
                .iter()
                .take(3)
                .map(|p| &*p.cover)
                .chain(recent.iter().map(|a| &*a.cover))
                .take(7);
            let mut tile_count = 1usize;
            for c in tile_covers {
                tile_count += 1;
                push(c, tile_bucket);
            }
            let lines = tile_count.div_ceil(cols);
            let mut shelf_y = 24.0 + lines as f32 * (tile_h + gap) - gap + 56.0;
            let ((columns, width), (top, height)) = (self.grid(), self.list_window(0.0));
            let full = width + 60.0 + 24.0 * crate::theme::LINE;
            let (near, card_bucket) = (top - full..top + height, self.bucket(width - 24.0));
            for i in 0..=home.len() {
                let len = home.get(i).map_or(playlists.len(), Vec::len);
                let shown = near.contains(&shelf_y);
                shelf_y += either(len == 0, 0.0, full) + 40.0;
                if !shown {
                    continue;
                }
                match home.get(i) {
                    Some(a) => a
                        .iter()
                        .take(columns)
                        .for_each(|a| push(&a.cover, card_bucket)),
                    None => playlists
                        .iter()
                        .take(columns)
                        .for_each(|p| push(&p.cover, card_bucket)),
                }
            }
        }
        if let Some(lib) = self.data::<Lib>("lib") {
            let (view, columns, col_w, row_h) = self.lib_layout();
            if view != 0 {
                let size = match view {
                    2 => col_w - 8.0,
                    3 => col_w - 24.0,
                    _ => 48.0,
                };
                let bucket = self.bucket(size);
                let limit = ((self.view_size().1 / row_h).ceil() as usize + 5) * columns;
                let covers = lib
                    .playlists
                    .iter()
                    .map(|p| &*p.cover)
                    .chain(lib.albums.iter().map(|a| &*a.cover))
                    .chain(lib.artists.iter().map(|a| &*a.cover));
                covers.take(limit).for_each(|c| push(c, bucket));
            }
        }
        self.load_covers(&ids, true)
    }

    pub(super) fn want_covers(&mut self, ids: &[CoverId]) -> Effect {
        self.load_covers(ids, false)
    }

    fn load_covers(&mut self, ids: &[CoverId], disk_only: bool) -> Effect {
        self.session.as_ref()?;
        let covers = &mut self.covers;
        let visible = covers.visible.lock().expect("cover set");
        let mut wanted = Vec::new();
        for (id, size) in ids {
            covers.tick += 1;
            let (name, hash) = id.split_once('#').unwrap_or((id, ""));
            let mut known = "";
            if let Some(e) = covers.map.get_mut(name) {
                if hash.is_empty() || e.0 == hash {
                    let want = slot(*size);
                    let fb = e.1[want].is_none() && *size == SIZES[0];
                    if let Some(s) = &mut e.1[either(fb, slot(crate::api::THUMB), want)] {
                        s.0 = covers.tick;
                        continue;
                    }
                }
                known = &e.0;
            }
            let fresh = (hash.is_empty() && !known.is_empty()).then(|| format!("{name}#{known}"));
            let key = (fresh.unwrap_or_else(|| id.clone()), *size);
            let current = visible.get(name);
            let ok = !name.is_empty() && !name.ends_with(':') && !covers.failed.contains(&key.0);
            if ok && !superseded(id, current) && covers.want.insert(key.clone()) {
                wanted.push((key, current.is_some()));
            }
        }
        drop(visible);
        (!wanted.is_empty()).then_some(())?;
        let visible = self.covers.visible.clone();
        let done = move |a: &mut App, (covers, missing): (Images, Vec<(CoverId, bool)>)| {
            a.covers.disk_reads = a.covers.disk_reads.saturating_sub(1);
            a.covers.wait &= a.covers.disk_reads > 0;
            let shown = a.add_covers((covers, false, true));
            let load = missing.into_iter().filter_map(|(key, was_visible)| {
                let track = was_visible || disk_only;
                if track && is_gone(&visible, &key.0) {
                    a.covers.want.remove(&key);
                    a.covers.shown.retain(|s| *s != key);
                    return None;
                }
                let vis = track.then(|| visible.clone());
                a.ask(move |s| fetch_cover(s, key, vis), App::add_covers)
            });
            batch![shown, Task::batch(load)]
        };
        if disk_only {
            let s = self.session.as_ref().expect("a session");
            let (covers, slow, _, missing, asked) = read_cached(s, wanted, None);
            let _ = self.add_covers((covers, false, true));
            for (key, _) in missing {
                self.covers.want.remove(&key);
            }
            (!slow.is_empty()).then_some(())?;
            self.covers.disk_reads += 1;
            return self.ask(move |s| finish_slow(s, slow, asked, Vec::new()), done);
        }
        self.covers.disk_reads += 1;
        let read_vis = self.covers.visible.clone();
        let read = move |s: Session| async move {
            let ((mut covers, slow, mut skipped, missing, asked), s) = off(move || {
                let batch = read_cached(&s, wanted, Some(&read_vis));
                (batch, s)
            })
            .await;
            let (mut decoded, missing) = finish_slow(s, slow, asked, missing).await;
            covers.append(&mut decoded);
            covers.append(&mut skipped);
            (covers, missing)
        };
        self.ask(read, done)
    }

    fn add_covers(&mut self, (covers, offline, silent): (Images, bool, bool)) -> Effect {
        let song = self.current_song().map(|s| self.cover_key(&s.cover));
        let playing = |(key, cover): &Cover| Some(&*key.0) == song && cover.is_ok();
        let art = self.media.is_some() && self.os.art.is_none() && covers.iter().any(playing);
        let mut error = None;
        let visible = self.covers.visible.clone();
        let visible = visible.lock().expect("cover set");
        for (key, cover) in covers {
            self.covers.want.remove(&key);
            if key.1 == crate::api::THUMB {
                self.covers.want.remove(&(key.0.clone(), SIZES[0]));
            }
            if superseded(&key.0, visible.get(bare(&key.0))) {
                continue;
            }
            match cover {
                Ok(cover) => self.covers.insert(key.0, key.1, cover),
                Err(e) if e.is_empty() => self.covers.shown.retain(|s| *s != key),
                Err(e) => {
                    (!offline).then(|| self.covers.failed.insert(key.0));
                    if !silent {
                        error = Some(e);
                    }
                }
            }
        }
        let warning = error.and_then(|e| self.warn(e, "Could not load a cover. "));
        batch![warning, art.then(|| self.media_art()).flatten()]
    }
}
