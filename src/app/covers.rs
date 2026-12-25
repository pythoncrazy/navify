use std::path::{Path, PathBuf};

use bytes::Bytes;
use tokio::sync::Semaphore;

use super::*;

pub(super) const COVER_CAP: usize = 8 * 1024 * 1024;
pub(super) const SIZES: [u32; 4] = [128, 192, 300, LARGE];
pub const LARGE: u32 = 640;
pub(super) const MEDIA_ART: f32 = 56.0;

type Visible = Mutex<HashMap<String, String>>;
type CoverId = (String, u32);
type Loaded<T> = (CoverId, Result<T, String>);
type Images = Vec<Loaded<Decoded>>;
type Wanted = Vec<(CoverId, bool)>;
type Slot = (u64, image::Handle, usize);

#[derive(Default)]
struct Entry {
    hash: String,
    slots: [Option<Box<Slot>>; 4],
    color: Option<Color>,
}

#[derive(Default)]
pub struct Covers {
    map: HashMap<String, Entry>,
    tick: u64,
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

fn is_blank(id: &str) -> bool {
    let id = bare(id);
    id.is_empty() || id.ends_with(':')
}

fn crop_of(id: &str) -> Option<&str> {
    crate::api::crop(id).map(|(_, url)| url)
}

fn superseded(id: &str, current: Option<&String>) -> bool {
    id.contains('#') && current.is_some_and(|k| k.contains('#') && *k != id)
}

fn slot(size: u32) -> usize {
    let slot = SIZES.iter().position(|bucket| *bucket == size);
    slot.expect("the cover size is a bucket")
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
        let other = || {
            let url = crop_of(id)?;
            let mut crops = self.map.iter().filter(|(k, _)| crop_of(k) == Some(url));
            crops.next().map(|(_, entry)| entry)
        };
        self.map.get(id).or_else(other)
    }

    pub(super) fn get(&self, id: &str, size: u32) -> Option<image::Handle> {
        let slots = self.entry(id)?.slots.iter().zip(SIZES);
        let images = slots.filter_map(|(slot, px)| Some((px.abs_diff(size), slot.as_ref()?)));
        images.min_by_key(|x| x.0).map(|x| x.1.1.clone())
    }

    pub fn color(&self, id: &str) -> Option<Color> {
        self.entry(id)?.color
    }

    pub fn bytes(&self) -> usize {
        let slots = self.map.values().flat_map(|entry| &entry.slots).flatten();
        slots.map(|slot| slot.2).sum()
    }

    pub(super) fn insert(&mut self, id: String, size: u32, (color, image, bytes): Decoded) {
        let (id, hash) = id.split_once('#').unwrap_or((&id, ""));
        if let Some(url) = crop_of(id) {
            let shown = |k: &str| self.shown.iter().any(|(id, _)| bare(id) == k);
            self.map
                .retain(|k, _| k == id || crop_of(k) != Some(url) || shown(k));
        }
        self.tick += 1;
        let entry = self.map.entry(id.to_string()).or_default();
        if hash.is_empty() && !entry.hash.is_empty() {
            return;
        }
        if !hash.is_empty() && entry.hash != hash {
            (entry.slots, entry.hash, entry.color) = (Default::default(), hash.into(), None);
        }
        entry.color = color.or(entry.color);
        entry.slots[slot(size)] = Some(Box::new((self.tick, image, bytes)));
        let mut total = self.bytes();
        if total <= COVER_CAP {
            return;
        }
        fn shared(id: &str) -> &str {
            crop_of(id).unwrap_or(id)
        }
        let kept: HashSet<&str> = self.shown.iter().map(|(id, _)| shared(bare(id))).collect();
        let entries = self.map.iter_mut().filter(|e| !kept.contains(shared(e.0)));
        let slots = entries.flat_map(|(_, entry)| &mut entry.slots);
        let mut full: Vec<_> = slots.filter_map(|s| Some((s.as_ref()?.0, s))).collect();
        full.sort_unstable_by_key(|(used, _)| *used);
        let mut iter = full.into_iter();
        while total > COVER_CAP
            && let Some((_, slot)) = iter.next()
        {
            total -= slot.take().map_or(0, |s| s.2);
        }
        self.map.retain(|_, e| e.slots.iter().any(Option::is_some));
    }
}

static COLORS: LazyLock<Mutex<(PathBuf, HashMap<String, Color>)>> = LazyLock::new(Default::default);

pub(super) fn clear_colors() {
    *COLORS.lock().expect("color lock") = Default::default();
}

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
        let map = text.split_inclusive('\n').filter_map(parse).collect();
        *colors = (file.to_path_buf(), map);
    }
    colors
}

async fn decode_one(s: Session, file: PathBuf, (key, raw): Loaded<Bytes>) -> Loaded<Decoded> {
    static DECODE: Semaphore = Semaphore::const_new(4);
    let _permit = DECODE.acquire().await.expect("decode semaphore");
    off(move || {
        let (id, size) = &key;
        let known = colors(&file).1.get(id).copied();
        let cover = raw.and_then(|raw| {
            decode(raw, id, *size, known, &s.cover_file(id, *size)).inspect_err(|_| {
                for size in SIZES {
                    let _ = std::fs::remove_file(s.cover_file(id, size));
                }
            })
        });
        if known.is_none()
            && let Ok((Some(color), ..)) = &cover
        {
            let mut map = colors(&file);
            if map.1.insert(id.clone(), *color).is_none() {
                let _ = file.parent().map(std::fs::create_dir_all);
                let [r, g, b, _] = color.into_rgba8();
                let line = format!("{id} {r:02x}{g:02x}{b:02x}\n");
                let mut opt = std::fs::File::options();
                let file = opt.create(true).append(true).open(&file);
                let _ = file.and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
            }
        }
        (key, cover)
    })
    .await
}

async fn decode_all(s: &Session, files: Vec<Loaded<Bytes>>) -> Images {
    use iced::futures::{StreamExt, stream};
    let file = s.cover_file("", 0).with_file_name("colors");
    let jobs = files
        .into_iter()
        .map(|i| decode_one(s.clone(), file.clone(), i));
    stream::iter(jobs).buffer_unordered(4).collect().await
}

async fn read_covers(s: Session, wanted: Wanted) -> (Images, Wanted) {
    let (files, mut missing, mut asked, s) = off(move || {
        let asked: HashSet<CoverId> = wanted.iter().map(|w| w.0.clone()).collect();
        let (mut files, mut missing) = (Vec::new(), Vec::new());
        for ((id, size), visible) in wanted {
            let file = larger_first(size).find_map(|found| {
                let raw = std::fs::read(s.cover_file(&id, found)).ok()?;
                (!raw.is_empty()).then_some((found, raw))
            });
            let found = file.as_ref().map_or(0, |f| f.0);
            let store = either(
                size == SIZES[0] && found == crate::api::THUMB,
                found,
                found.min(size),
            );
            let key = (id.clone(), store);
            files.extend(file.map(|(_, raw)| (key, Ok(raw.into()))));
            if found < size {
                missing.push(((id, size), visible));
            }
        }
        (files, missing, asked, s)
    })
    .await;
    let mut covers = decode_all(&s, files).await;
    let damaged = covers.extract_if(.., |c| c.1.is_err());
    let damaged = damaged.filter_map(|(k, _)| {
        if asked.remove(&k) {
            return Some(k);
        }
        let small = (k.0, SIZES[0]);
        (k.1 == crate::api::THUMB && asked.remove(&small)).then_some(small)
    });
    missing.extend(damaged.map(|k| (k, false)));
    (covers, missing)
}

async fn download(s: Session, key: CoverId, shown: bool, visible: Arc<Visible>) -> (Images, bool) {
    static NET: Semaphore = Semaphore::const_new(16);
    let net = NET.acquire().await.expect("the cover semaphore is open");
    let gone = shown
        && !visible
            .lock()
            .expect("cover set")
            .contains_key(bare(&key.0));
    let mut offline = false;
    let raw = match gone {
        true => Err(String::new()),
        false => s.cover(&key.0, key.1).await.map_err(|e| {
            offline = error_kind(&e) == Some(std::io::ErrorKind::NotConnected);
            e.to_string()
        }),
    };
    drop(net);
    (decode_all(&s, vec![(key, raw)]).await, offline)
}

impl App {
    pub fn bucket(&self, px: f32) -> u32 {
        let need = px * self.cfg.settings.zoom * self.window.scale.unwrap_or(1.0);
        let size = SIZES.into_iter().find(|&size| size as f32 >= need);
        size.unwrap_or(LARGE)
    }

    pub(super) fn cover_key<'a>(&'a self, id: &'a str) -> &'a str {
        if id.contains('#')
            || id.starts_with("o:")
            || id.starts_with("w:")
            || crate::api::crop(id).is_some()
        {
            return id;
        }
        let album = self.catalog.as_ref().and_then(|c| c.album(id));
        album.map_or(id, |a| &*a.cover)
    }

    pub(crate) fn image(&self, id: &str, size: u32) -> Option<image::Handle> {
        let id = self.cover_key(id);
        if is_blank(id) {
            return None;
        }
        self.covers.frame.borrow_mut().push((id.into(), size));
        self.covers.get(id, size)
    }

    pub(super) fn prefetch(&mut self) -> Effect {
        use iced::futures::{StreamExt, stream};
        if self.prefetch.is_some() {
            return None;
        }
        let (s, data) = (self.session.clone()?, self.catalog.as_ref()?.data.clone());
        let id = s.server.id.clone();
        let missing = off(move || {
            let dir = crate::api::cache_dir("covers").join(id);
            let suffix = format!("-{}", crate::api::THUMB);
            let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
            let names = entries.filter_map(|e| e.file_name().into_string().ok());
            let mut seen: HashSet<_> = names.filter(|n| n.ends_with(&suffix)).collect();
            let covers = data.0.iter().map(|a| &a.cover);
            let covers = covers.chain(data.1.iter().map(|a| &a.cover));
            let need = |c: &&Arc<str>| {
                !c.is_empty() && seen.insert(crate::api::cover_name(c, crate::api::THUMB))
            };
            covers.filter(need).cloned().collect::<Vec<_>>()
        });
        let load = async move {
            let download = async |id: Arc<str>| drop(s.cover(&id, crate::api::THUMB).await);
            let covers = stream::iter(missing.await);
            covers.for_each_concurrent(6, download).await;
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

    pub(super) fn want_covers(&mut self, ids: &[CoverId]) -> Effect {
        self.session.as_ref()?;
        let covers = &mut self.covers;
        let visible = covers.visible.lock().expect("cover set");
        let mut wanted = Vec::new();
        for (id, size) in ids {
            covers.tick += 1;
            let (name, hash) = id.split_once('#').unwrap_or((id, ""));
            let mut known = "";
            if let Some(e) = covers.map.get_mut(name) {
                if hash.is_empty() || e.hash == hash {
                    let want = slot(*size);
                    let hit = match e.slots[want].is_some() {
                        true => e.slots[want].as_mut(),
                        false if *size == SIZES[0] => e.slots[slot(crate::api::THUMB)].as_mut(),
                        false => None,
                    };
                    if let Some(s) = hit {
                        s.0 = covers.tick;
                        continue;
                    }
                }
                known = &e.hash;
            }
            let key = match hash.is_empty() && !known.is_empty() {
                true => (format!("{name}#{known}"), *size),
                false => (id.clone(), *size),
            };
            let current = visible.get(name);
            if !is_blank(id)
                && !covers.failed.contains(&key.0)
                && !superseded(id, current)
                && covers.want.insert(key.clone())
            {
                wanted.push((key, current.is_some()));
            }
        }
        drop(visible);
        if wanted.is_empty() {
            return None;
        }
        self.covers.disk_reads += 1;
        let visible = self.covers.visible.clone();
        let read = |s| read_covers(s, wanted);
        self.ask(read, move |a, (covers, missing)| {
            a.covers.disk_reads = a.covers.disk_reads.saturating_sub(1);
            a.covers.wait &= a.covers.disk_reads > 0;
            let shown = a.add_covers((covers, false));
            let load = missing.into_iter().filter_map(|(key, was_visible)| {
                let visible = visible.clone();
                a.ask(|s| download(s, key, was_visible, visible), App::add_covers)
            });
            batch![shown, Task::batch(load)]
        })
    }

    fn add_covers(&mut self, (covers, offline): (Images, bool)) -> Effect {
        let song = self.current_song().map(|s| self.cover_key(&s.cover));
        let playing = |(key, cover): &Loaded<Decoded>| Some(&*key.0) == song && cover.is_ok();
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
                    if !offline {
                        self.covers.failed.insert(key.0);
                    }
                    error = Some(e);
                }
            }
        }
        let warning = error.and_then(|e| self.warn(e, "Could not load a cover. "));
        batch![warning, art.then(|| self.media_art()).flatten()]
    }
}
