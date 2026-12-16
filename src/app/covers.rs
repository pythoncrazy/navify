use super::*;

pub(super) const COVER_CAP: usize = 8 * 1024 * 1024;
pub(super) const SIZES: [u32; 4] = [128, 192, 300, 640];
pub(super) type Decoded = (Color, image::Handle, usize);
pub(super) type Slot = Option<(u64, image::Handle, usize)>;
pub(super) fn bare(id: &str) -> &str {
    id.split_once('#').map_or(id, |x| x.0)
}

pub(super) fn superseded(id: &str, current: Option<&String>) -> bool {
    id.contains('#') && current.is_some_and(|k| k.contains('#') && *k != id)
}

#[derive(Debug, Default)]
pub struct Covers {
    map: HashMap<String, (String, [Slot; 4], Color)>,
    pub bytes: usize,
    tick: u64,
    pub(super) want: HashSet<(String, u32)>,
    pub(super) failed: HashSet<String>,
    pub wait: bool,
    pub(super) disk: usize,
    pub(super) frame: RefCell<Vec<(String, u32)>>,
    pub(super) shown: Vec<(String, u32)>,
    pub(super) visible: Arc<Mutex<HashMap<String, String>>>,
    pub(super) used: Cell<usize>,
}

pub(super) fn slot(size: u32) -> usize {
    let i = SIZES.iter().position(|s| *s == size);
    i.unwrap_or_else(|| panic!("cover size {size} is not a bucket"))
}

pub(super) fn cover_sizes(size: u32) -> impl Iterator<Item = u32> {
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

pub(super) fn decode(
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

impl App {
    pub fn bucket(&self, px: f32) -> u32 {
        let need = px * self.scale();
        SIZES.into_iter().find(|&s| s as f32 >= need).unwrap_or(640)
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

    pub(super) fn prefetch(&self) -> Task<Message> {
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

    pub fn lead_artist(&self) -> Option<&str> {
        let s = self.current_song().filter(|s| s.url.is_empty())?;
        let id = s.artists.first().map_or(&*s.artist_id, |a| &a.id);
        (!id.is_empty()).then_some(id)
    }

    pub fn artist_cover<'a>(&'a self, id: &'a str) -> &'a str {
        let cover = self.find_artist(id).map(|a| &*a.cover);
        cover.filter(|c| !c.is_empty()).unwrap_or(id)
    }

    pub(super) fn about(&mut self) -> Task<Message> {
        let go = self.panel == 1 && !self.full;
        let id = self.lead_artist().filter(|_| go);
        let id = id.map(|id| format!("info:{id}"));
        let lyr = go || self.route == "lyrics";
        let lyr = self.current_song().filter(|s| lyr && s.url.is_empty());
        let lyr = lyr.map(|s| format!("lyrics:{}", s.id));
        Task::batch([id, lyr].into_iter().flatten().map(|k| self.request(&k, 0)))
    }

    pub(super) fn media_art(&self) -> Task<Message> {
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

    pub(super) fn want_covers(&mut self, ids: &[(String, u32)]) -> Task<Message> {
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
}
