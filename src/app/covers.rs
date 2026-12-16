use std::io::Cursor;
use std::path::{Path, PathBuf};

use ::image::{ImageFormat, ImageReader, RgbaImage};
use bytes::Bytes;
use tokio::sync::Semaphore;

use super::*;

pub(super) const COVER_CAP: usize = 8 * 1024 * 1024;
pub(super) const SIZES: [u32; 4] = [128, 192, 300, 640];
const THUMB: u32 = 192;
pub(super) const MEDIA_ART: f32 = 56.0;

type Visible = Mutex<HashMap<String, String>>;
type Decoded = (Color, image::Handle, usize);
type CoverId = (String, u32);
type Loaded<T> = (CoverId, Result<T, String>);

#[derive(Debug)]
struct Slot {
    used: u64,
    image: image::Handle,
    bytes: usize,
}

#[derive(Debug)]
struct Entry {
    hash: String,
    slots: [Option<Slot>; 4],
    color: Color,
}

#[derive(Debug, Default)]
pub struct Covers {
    map: HashMap<String, Entry>,
    pub bytes: usize,
    tick: u64,
    pub(super) want: HashSet<CoverId>,
    pub(super) failed: HashSet<String>,
    pub wait: bool,
    pub(super) disk: usize,
    pub(super) frame: RefCell<Vec<CoverId>>,
    pub(super) shown: Vec<CoverId>,
    visible: Arc<Visible>,
    pub(super) used: Cell<usize>,
}

fn bare(id: &str) -> &str {
    id.split_once('#').map_or(id, |x| x.0)
}

fn is_blank(id: &str) -> bool {
    bare(id).rsplit(':').next().is_none_or(str::is_empty)
}

fn superseded(id: &str, current: Option<&String>) -> bool {
    id.contains('#') && current.is_some_and(|k| k.contains('#') && *k != id)
}

fn slot(size: u32) -> usize {
    let i = SIZES.iter().position(|s| *s == size);
    i.unwrap_or_else(|| panic!("cover size {size} is not a bucket"))
}

fn larger_first(size: u32) -> impl Iterator<Item = u32> {
    let (smaller, larger) = SIZES.split_at(slot(size));
    larger.iter().chain(smaller.iter().rev()).copied()
}

impl Covers {
    pub(crate) fn loading(&self) -> bool {
        let missing = |(id, size): &CoverId| self.get(id, *size).is_none();
        self.disk > 0 || self.frame.borrow()[..self.used.get()].iter().any(missing)
    }

    pub fn get(&self, id: &str, size: u32) -> Option<image::Handle> {
        let slots = self.map.get(bare(id))?.slots.iter().zip(SIZES);
        slots
            .filter_map(|(slot, bucket)| Some((bucket.abs_diff(size), &slot.as_ref()?.image)))
            .min_by_key(|x| x.0)
            .map(|x| x.1.clone())
    }

    pub fn color(&self, id: &str) -> Option<Color> {
        self.map.get(bare(id)).map(|entry| entry.color)
    }

    pub fn insert(&mut self, id: String, size: u32, (color, image, bytes): Decoded) {
        let (id, hash) = id.split_once('#').unwrap_or((&id, ""));
        self.tick += 1;
        let entry = self.map.entry(id.to_string()).or_insert_with(|| Entry {
            hash: String::new(),
            slots: Default::default(),
            color,
        });
        entry.color = color;
        if !hash.is_empty() && entry.hash != hash {
            let freed = entry.slots.iter_mut().filter_map(Option::take);
            self.bytes -= freed.map(|slot| slot.bytes).sum::<usize>();
            entry.hash = hash.to_string();
        }
        let used = self.tick;
        let old = entry.slots[slot(size)].replace(Slot { used, image, bytes });
        self.bytes = self.bytes + bytes - old.map_or(0, |slot| slot.bytes);
        while self.bytes > COVER_CAP {
            let oldest = self
                .map
                .iter()
                .filter(|(id, _)| self.shown.iter().all(|(shown, _)| bare(shown) != *id))
                .flat_map(|(id, entry)| {
                    let slots = entry.slots.iter().enumerate();
                    slots.filter_map(move |(i, slot)| Some((slot.as_ref()?.used, id, i)))
                })
                .min();
            let Some((_, id, i)) = oldest else {
                break;
            };
            let id = id.clone();
            let slots = &mut self.map.get_mut(&id).expect("the cover is cached").slots;
            self.bytes -= slots[i].take().expect("the slot is full").bytes;
            if slots.iter().all(Option::is_none) {
                self.map.remove(&id);
            }
        }
    }
}

fn write_scaled(img: &RgbaImage, file: &Path, limit: Option<usize>) -> Option<Vec<u8>> {
    use ::image::{RgbImage, buffer::ConvertBuffer, codecs::jpeg::JpegEncoder};
    let mut out = Cursor::new(Vec::new());
    if img.pixels().all(|p| p[3] == 255) {
        let jpeg = JpegEncoder::new_with_quality(&mut out, 90);
        let rgb: RgbImage = img.convert();
        rgb.write_with_encoder(jpeg).ok()?;
    } else if limit.is_none() {
        img.write_to(&mut out, ImageFormat::Png).ok()?;
    } else {
        return None;
    }
    let out = out.into_inner();
    if limit.is_some_and(|limit| out.len() >= limit) {
        return None;
    }
    config::write(file, &out, false).ok()?;
    Some(out)
}

pub(super) fn decode(
    raw: Bytes,
    key: &str,
    size: u32,
    color: Option<Color>,
    file: &Path,
) -> Result<Decoded, String> {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    static SCALED: Mutex<Vec<(u64, Decoded)>> = Mutex::new(Vec::new());
    let round = key.starts_with("o:");
    let banner = key
        .strip_prefix('b')
        .and_then(|key| key.split_once(':')?.0.parse::<f32>().ok());
    let (size, aspect) = match banner {
        Some(tenths) => (1280, Some(tenths / 10.0)),
        None => (size, key.starts_with("w:").then_some(5.0 / 3.0)),
    };
    let plain = aspect.is_none() && !round;
    let reader = || ImageReader::new(Cursor::new(&raw)).with_guessed_format();
    if plain
        && let Some(color) = color
        && let Some((w, h)) = reader().ok().and_then(|r| r.into_dimensions().ok())
        && w <= size
        && h <= size
    {
        return Ok((color, image::Handle::from_bytes(raw.clone()), raw.len()));
    }
    let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one((
        &raw[..],
        size,
        round,
        aspect.map(f32::to_bits),
    ));
    let scaled = SCALED.lock().expect("cover lock");
    let cached = scaled.iter().find(|e| e.0 == hash).map(|e| e.1.clone());
    drop(scaled);
    if let Some(cover) = cached {
        if !round
            && let image::Handle::Rgba {
                width,
                height,
                pixels,
                ..
            } = &cover.1
        {
            let img = RgbaImage::from_raw(*width, *height, pixels.to_vec());
            write_scaled(&img.expect("the pixels fit the size"), file, None);
        }
        return Ok(cover);
    }
    let mut img = ::image::load_from_memory(&raw).map_err(|e| e.to_string())?;
    if let Some(aspect) = aspect {
        let h = ((img.width() as f32 / aspect) as u32).min(img.height());
        let w = ((h as f32 * aspect) as u32).min(img.width());
        img = img.crop_imm((img.width() - w) / 2, (img.height() - h) * 3 / 10, w, h);
    }
    let large = img.width() > size || img.height() > size;
    if large {
        img = img.thumbnail(size, size);
    }
    let color = color.unwrap_or_else(|| palette::accent(&img));
    if plain && !large {
        let png = raw.starts_with(b"\x89PNG");
        let small = png.then(|| write_scaled(&img.into_rgba8(), file, Some(raw.len())));
        let raw = small.flatten().map_or(raw, Bytes::from);
        return Ok((color, image::Handle::from_bytes(raw.clone()), raw.len()));
    }
    let mut img = img.into_rgba8();
    if plain {
        write_scaled(&img, file, None);
    }
    let (w, h) = img.dimensions();
    if round {
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let distance = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
            let alpha = (cx.min(cy) - distance + 0.5).clamp(0.0, 1.0);
            pixel[3] = (pixel[3] as f32 * alpha) as u8;
        }
    }
    let bytes = (w * h * 4) as usize;
    let cover = (color, image::Handle::from_rgba(w, h, img.into_raw()), bytes);
    if large && aspect.is_none() && size <= 300 {
        let mut scaled = SCALED.lock().expect("cover lock");
        scaled.truncate(3);
        scaled.insert(0, (hash, cover.clone()));
    }
    Ok(cover)
}

fn read_colors(file: &Path) -> HashMap<String, Color> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    if text.len() > 1 << 20 {
        let _ = std::fs::remove_file(file);
    }
    let parse = |line: &str| {
        let (id, color) = line.rsplit_once(' ')?;
        let [_, r, g, b] = u32::from_str_radix(color, 16).ok()?.to_be_bytes();
        Some((id.to_string(), Color::from_rgb8(r, g, b)))
    };
    text.lines().filter_map(parse).collect()
}

async fn decode_all(s: &Session, files: Vec<Loaded<Bytes>>) -> Vec<Loaded<Decoded>> {
    static ONE: Semaphore = Semaphore::const_new(1);
    static COLORS: LazyLock<Mutex<(PathBuf, HashMap<String, Color>)>> =
        LazyLock::new(Default::default);
    if files.is_empty() {
        return Vec::new();
    }
    let _one = ONE.acquire().await.expect("the decode semaphore is open");
    let s = s.clone();
    off(move || {
        let file = s.cover_file("", 0).with_file_name("colors");
        let mut colors = COLORS.lock().expect("color lock");
        if colors.0 != file {
            *colors = (file.clone(), read_colors(&file));
        }
        let mut added = String::new();
        let decode = |(key, raw): Loaded<Bytes>| {
            let (id, size) = &key;
            let color = colors.1.get(id).copied();
            let cover = raw.and_then(|raw| {
                decode(raw, id, *size, color, &s.cover_file(id, *size)).inspect_err(|_| {
                    for size in SIZES {
                        let _ = std::fs::remove_file(s.cover_file(id, size));
                    }
                })
            });
            if let Ok((color, ..)) = &cover
                && colors.1.insert(id.clone(), *color).is_none()
            {
                let [r, g, b, _] = color.into_rgba8();
                added += &format!("{id} {r:02x}{g:02x}{b:02x}\n");
            }
            (key, cover)
        };
        let covers = files.into_iter().map(decode).collect();
        if !added.is_empty() {
            let mut options = std::fs::File::options();
            let file = options.create(true).append(true).open(&file);
            let _ = file.and_then(|mut f| std::io::Write::write_all(&mut f, added.as_bytes()));
        }
        covers
    })
    .await
}

async fn read_covers(
    s: Session,
    wanted: Vec<(CoverId, bool)>,
) -> (Vec<Loaded<Decoded>>, Vec<(CoverId, bool)>) {
    let (files, mut missing, s) = off(move || {
        let (mut files, mut missing) = (Vec::new(), Vec::new());
        for (key, visible) in wanted {
            let file = larger_first(key.1).find_map(|size| {
                let raw = std::fs::read(s.cover_file(&key.0, size)).ok()?;
                (!raw.is_empty()).then_some((size, raw))
            });
            let found = file.as_ref().map_or(0, |file| file.0);
            files
                .extend(file.map(|(size, raw)| ((key.0.clone(), size.min(key.1)), Ok(raw.into()))));
            if found < key.1 {
                missing.push((key, visible));
            }
        }
        (files, missing, s)
    })
    .await;
    let mut covers = decode_all(&s, files).await;
    let damaged = covers.extract_if(.., |cover| cover.1.is_err());
    missing.extend(damaged.map(|(key, _)| (key, false)));
    (covers, missing)
}

async fn download(
    s: Session,
    key: CoverId,
    was_visible: bool,
    visible: Arc<Visible>,
) -> Vec<Loaded<Decoded>> {
    static NET: Semaphore = Semaphore::const_new(16);
    let net = NET.acquire().await.expect("the cover semaphore is open");
    let seen = || {
        visible
            .lock()
            .expect("cover set")
            .contains_key(bare(&key.0))
    };
    let raw = if was_visible && !seen() {
        Err(String::new())
    } else {
        s.cover(&key.0, key.1).await.map_err(|e| e.to_string())
    };
    drop(net);
    decode_all(&s, vec![(key, raw)]).await
}

impl App {
    pub fn bucket(&self, px: f32) -> u32 {
        let need = px * self.scale();
        SIZES.into_iter().find(|&s| s as f32 >= need).unwrap_or(640)
    }

    pub fn cover_key<'a>(&'a self, id: &'a str) -> &'a str {
        let album = self.catalog.as_ref().and_then(|c| c.album(id));
        album.map_or(id, |a| &*a.cover)
    }

    pub(crate) fn image(&self, id: &str, size: u32) -> Option<image::Handle> {
        let id = self.cover_key(id);
        if is_blank(id) {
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

    pub(super) fn prefetch(&self) -> Task<Message> {
        use iced::futures::{StreamExt, stream};
        let (Some(s), Some(catalog)) = (self.session.clone(), &self.catalog) else {
            return Task::none();
        };
        let (disk, data) = (s.clone(), catalog.data.clone());
        let missing = off(move || {
            let (artists, albums, _) = &*data;
            let artists = artists.iter().map(|a| &a.cover);
            artists
                .chain(albums.iter().map(|a| &a.cover))
                .filter(|id| !id.is_empty() && !disk.cover_file(id, THUMB).exists())
                .cloned()
                .collect::<Vec<_>>()
        });
        let load = async move {
            let download = async |id: Arc<str>| drop(s.cover(&id, THUMB).await);
            stream::iter(missing.await)
                .for_each_concurrent(6, download)
                .await;
            crate::api::trim();
        };
        Task::perform(load, |()| Message::Noop)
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

    pub(super) fn show_covers(&mut self) -> Task<Message> {
        let covers = &mut self.covers;
        let mut ids = std::mem::take(&mut covers.shown);
        std::mem::swap(&mut ids, covers.frame.get_mut());
        let mut visible = covers.visible.lock().expect("cover set");
        visible.clear();
        for (id, _) in &ids {
            let key = visible
                .entry(bare(id).to_owned())
                .or_insert_with(|| id.clone());
            if !key.contains('#') && id.contains('#') {
                key.clone_from(id);
            }
        }
        drop(visible);
        let load = self.want_covers(&ids);
        self.covers.shown = ids;
        self.covers.wait &= self.covers.disk > 0;
        load
    }

    pub(super) fn want_covers(&mut self, ids: &[CoverId]) -> Task<Message> {
        if self.session.is_none() {
            return Task::none();
        }
        let covers = &mut self.covers;
        let visible = covers.visible.lock().expect("cover set");
        let mut wanted = Vec::new();
        for key @ (id, size) in ids {
            covers.tick += 1;
            let (name, hash) = id.split_once('#').unwrap_or((id, ""));
            let entry = covers.map.get_mut(name);
            let entry = entry.filter(|entry| hash.is_empty() || entry.hash == hash);
            if let Some(slot) = entry.and_then(|entry| entry.slots[slot(*size)].as_mut()) {
                slot.used = covers.tick;
                continue;
            }
            let current = visible.get(name);
            if !is_blank(id)
                && !covers.failed.contains(id)
                && !superseded(id, current)
                && covers.want.insert(key.clone())
            {
                wanted.push((key.clone(), current.is_some()));
            }
        }
        drop(visible);
        if wanted.is_empty() {
            return Task::none();
        }
        self.covers.disk += 1;
        let visible = self.covers.visible.clone();
        self.ask(
            |s| read_covers(s, wanted),
            move |a, (covers, missing)| {
                a.covers.disk = a.covers.disk.saturating_sub(1);
                a.covers.wait &= a.covers.disk > 0;
                let mut tasks = vec![a.add_covers(covers)];
                tasks.extend(missing.into_iter().map(|(key, was_visible)| {
                    let visible = visible.clone();
                    a.ask(|s| download(s, key, was_visible, visible), App::add_covers)
                }));
                Task::batch(tasks)
            },
        )
    }

    fn add_covers(&mut self, covers: Vec<Loaded<Decoded>>) -> Task<Message> {
        let song = self.current_song().map(|s| self.cover_key(&s.cover));
        let playing = |(key, cover): &Loaded<Decoded>| Some(&*key.0) == song && cover.is_ok();
        let art = self.media.is_some() && self.os.2.is_none() && covers.iter().any(playing);
        let mut error = None;
        let visible = self.covers.visible.clone();
        let visible = visible.lock().expect("cover set");
        for (key, cover) in covers {
            self.covers.want.remove(&key);
            if superseded(&key.0, visible.get(bare(&key.0))) {
                continue;
            }
            match cover {
                Ok(cover) => self.covers.insert(key.0, key.1, cover),
                Err(e) if e.is_empty() => self.covers.shown.retain(|shown| *shown != key),
                Err(e) => {
                    self.covers.failed.insert(key.0);
                    error = Some(e);
                }
            }
        }
        let warning = error.map(|e| self.warn(e.clone(), &format!("Could not load a cover. {e}")));
        Task::batch(warning.into_iter().chain(art.then(|| self.media_art())))
    }

    pub(super) fn media_art(&self) -> Task<Message> {
        let Some((song, s)) = self.current_song().zip(self.session.clone()) else {
            return Task::none();
        };
        let key = self.cover_key(&song.cover).to_owned();
        if key.is_empty() {
            return Task::none();
        }
        let (id, size) = (key.clone(), self.bucket(MEDIA_ART));
        let lookup = off(move || {
            let file = larger_first(size)
                .map(|size| s.cover_file(&id, size))
                .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))?;
            if cfg!(target_os = "linux") {
                let url = reqwest::Url::from_file_path(file).ok()?;
                return Some(url.to_string());
            }
            Some(format!("file://{}", file.display()))
        });
        let set = move |a: &mut App, url| {
            let song = a.current_song();
            let same = song.is_some_and(|s| a.cover_key(&s.cover) == key);
            if same && a.os.2.is_none() {
                a.os.2 = url;
            }
            Task::none()
        };
        self.ask(|_| lookup, set)
    }
}
