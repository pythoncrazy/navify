use super::*;

const SAVE_WAIT: f32 = 5.0;

pub(crate) struct Rows<'a, T>(pub &'a [T], pub Option<&'a [u32]>);

impl<'a, T> Rows<'a, T> {
    pub fn len(&self) -> usize {
        self.1.map_or(self.0.len(), <[u32]>::len)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn get(&self, i: usize) -> Option<&'a T> {
        let row = self.1.map_or(Some(i), |o| Some(*o.get(i)? as usize));
        self.0.get(row?)
    }
    pub fn at(&self, i: usize) -> &'a T {
        self.get(i).expect("row in view")
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &'a T> + '_ {
        (0..self.len()).map(|i| self.at(i))
    }
}

#[derive(Clone, Default)]
pub struct Queue {
    pub(super) page: Option<AnyData>,
    added: Arc<Vec<Song>>,
    pub(super) order: Option<Arc<Vec<u32>>>,
}

#[derive(Default)]
pub struct Source {
    pub name: String,
    pub page: String,
}

impl Source {
    pub(super) fn new(name: impl Into<String>, page: &str) -> Self {
        Self {
            name: name.into(),
            page: page.into(),
        }
    }
}

#[derive(Default)]
pub(super) struct QueueSave {
    pub(super) seq: u64,
    pub(super) dirty: bool,
    pub(super) restore: bool,
    pub(super) timer: Timer,
    locks: HashMap<String, Arc<tokio::sync::Mutex<u64>>>,
}

impl QueueSave {
    pub(super) fn cancel(&mut self) {
        self.seq += 1;
        (self.timer, self.dirty, self.restore) = (None, false, false);
    }
}

impl From<Vec<Song>> for Queue {
    fn from(songs: Vec<Song>) -> Self {
        Self {
            page: Some(Arc::new(songs)),
            ..Default::default()
        }
    }
}

impl std::ops::Index<usize> for Queue {
    type Output = Song;
    fn index(&self, i: usize) -> &Song {
        self.get(i).expect("queue index")
    }
}

impl Queue {
    pub(super) fn base(&self) -> &[Song] {
        self.page.as_ref().and_then(song_list).map_or(&[], |x| x.0)
    }
    pub fn len(&self) -> usize {
        let songs = || self.base().len() + self.added.len();
        self.order.as_ref().map_or_else(songs, |order| order.len())
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub(super) fn order(&mut self) -> &mut Vec<u32> {
        let n = self.len();
        Arc::make_mut(self.order.get_or_insert_with(|| Arc::new(range(n))))
    }
    pub(super) fn row(&self, i: usize) -> Option<usize> {
        let order = self.order.as_deref();
        order.map_or(Some(i), |order| Some(*order.get(i)? as usize))
    }
    pub fn get(&self, i: usize) -> Option<&Song> {
        let (row, base) = (self.row(i)?, self.base());
        match row.checked_sub(base.len()) {
            Some(row) => self.added.get(row),
            None => base.get(row),
        }
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Song> + Clone {
        (0..self.len()).map(|i| &self[i])
    }
    pub(super) fn insert(&mut self, at: usize, songs: Vec<Song>) {
        if self.is_empty() {
            *self = songs.into();
            return;
        }
        let start = self.base().len() + self.added.len();
        if at != self.len() || self.order.is_some() {
            let rows = row32(start)..row32(start + songs.len());
            self.order().splice(at..at, rows);
        }
        Arc::make_mut(&mut self.added).extend(songs);
    }
    pub(super) fn remove(&mut self, at: usize) {
        let base = self.base().len();
        let row = self.order().remove(at) as usize;
        if row >= base {
            Arc::make_mut(&mut self.added).swap_remove(row - base);
            let (row, last) = (row32(row), row32(base + self.added.len()));
            if row != last {
                let moved = self.order().iter_mut().find(|i| **i == last);
                *moved.expect("moved song") = row;
            }
        }
    }
    pub(crate) fn is_row(&self, at: usize, rows: &Rows<'_, Song>, n: usize) -> bool {
        let Some(song) = rows.get(n) else {
            return false;
        };
        let base = std::ptr::eq(rows.0, self.base());
        if base && self.row(at).is_some_and(|row| row < rows.0.len()) {
            return std::ptr::eq(song, &self[at]);
        }
        let same = |s: &&Song| s.id == song.id;
        rows.iter().take(n).filter(same).count() == self.iter().take(at).filter(same).count()
    }
}

pub(super) fn row32(i: usize) -> u32 {
    u32::try_from(i).expect("queue size")
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct SavedQueue {
    pub hash: u64,
    pub order: Vec<u32>,
    pub page: String,
    pub name: String,
}

pub(super) fn queue_hash(queue: &Queue) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let ids: Vec<&str> = queue.iter().map(|s| &*s.id).collect();
    BuildHasherDefault::<DefaultHasher>::default().hash_one(ids)
}

pub(super) fn shuffle(rows: std::ops::Range<usize>, first: usize) -> Vec<u32> {
    let mut order: Vec<u32> = rows.map(row32).collect();
    fastrand::shuffle(&mut order);
    if let Some(i) = order.iter().position(|&row| row as usize == first) {
        order.swap(0, i);
    }
    order
}

impl App {
    pub fn current_song(&self) -> Option<&Song> {
        (self.index < self.queue.len()).then(|| &self.queue[self.real_at(self.index)])
    }

    pub fn real_at(&self, i: usize) -> usize {
        self.shuffle.as_ref().map_or(i, |order| {
            assert_eq!(order.len(), self.queue.len(), "shuffle covers the queue");
            order.get(i).map_or(i, |&row| row as usize)
        })
    }

    pub(crate) fn next_index(&self, manual: bool) -> Option<usize> {
        let next = self.index + usize::from(manual || self.repeat < 2);
        let wrap = (self.repeat > 0).then_some(0);
        let in_queue = |i: &usize| *i < self.queue.len();
        Some(next).filter(in_queue).or(wrap.filter(in_queue))
    }

    pub(super) fn queue_next_refresh(&self) {
        let Some(player) = &self.player else { return };
        let song = |i| &self.queue[self.real_at(i)];
        let next = self.next_index(false).filter(|&next| {
            let stations = [next, self.index].iter().any(|&i| !song(i).url.is_empty());
            !stations && self.sleep.is_none_or(|s| s.0 > 0)
        });
        player.queue_next(next.map(|i| self.track(song(i))));
    }

    pub fn repeat(&mut self) {
        self.repeat = (self.repeat + 1) % 3;
        self.queue_next_refresh();
    }

    pub(super) fn toggle_shuffle(&mut self) -> Effect {
        self.queue_drag = None;
        let current = self.current_song().map_or(0, |_| self.real_at(self.index));
        (self.shuffle, self.index) = match self.shuffle {
            Some(_) => (None, current),
            None => (Some(shuffle(0..self.queue.len(), current)), 0),
        };
        self.queue_next_refresh();
        let filled = !self.queue.is_empty();
        filled.then(|| self.save_later()).flatten()
    }

    pub(super) fn kept(&self) -> impl Fn(&Song) -> bool + use<> {
        let words = self.cfg.settings.queue_skip.to_lowercase();
        let words = words.split(',').map(str::trim).filter(|w| !w.is_empty());
        let words: Vec<String> = words.map(String::from).collect();
        move |s| {
            let texts = [&*s.title, &s.artist, &s.album, &s.genre];
            let skipped = |word: &String| texts.iter().any(|text| contains(text, word));
            !s.is_dir && (!s.url.is_empty() || !words.iter().any(skipped))
        }
    }

    pub(crate) fn add_to_queue(&mut self, mut songs: Vec<Song>, next: bool) -> Effect {
        (self.queue_drag, self.menu) = (None, None);
        if songs.is_empty() {
            return None;
        }
        songs.retain(self.kept());
        if songs.is_empty() {
            return Some(self.toast("The queue filter removed all the songs."));
        }
        let added = songs.len();
        let at = match self.current_song() {
            Some(_) if next => self.real_at(self.index) + 1,
            _ => self.queue.len(),
        };
        self.queue.insert(at, songs);
        if let Some(order) = &mut self.shuffle {
            for row in order.iter_mut().filter(|row| **row >= row32(at)) {
                *row += row32(added);
            }
            let end = order.len();
            let position = either(next, end.min(self.index + 1), end);
            let rows = match next {
                true => (at..at + added).map(row32).collect(),
                false => shuffle(at..at + added, usize::MAX),
            };
            order.splice(position..position, rows);
        }
        batch![self.queue_edited(), self.toast("Added to queue")]
    }

    pub(super) fn remove_from_queue(&mut self, i: usize) -> Effect {
        (self.queue_drag, self.menu) = (None, None);
        if i >= self.queue.len() || i == self.index {
            return None;
        }
        let removed = self.real_at(i);
        self.queue.remove(removed);
        if let Some(order) = &mut self.shuffle {
            order.remove(i);
            let after = order.iter_mut().filter(|row| **row > row32(removed));
            after.for_each(|row| *row -= 1);
        }
        self.index -= usize::from(i < self.index);
        self.queue_edited()
    }

    pub(super) fn drop_queue_row(&mut self) -> Effect {
        let (from, to) = self.queue_drag.take()?;
        let (first, last) = (from.min(to), from.max(to));
        if from == to || first <= self.index || last >= self.queue.len() {
            return None;
        }
        let order = self.shuffle.as_mut();
        let rows = &mut order.unwrap_or_else(|| self.queue.order())[first..=last];
        if from < to {
            rows.rotate_left(1);
        } else {
            rows.rotate_right(1);
        }
        self.queue_edited()
    }

    pub fn clear_queue(&mut self) -> Effect {
        self.replace_play();
        let done = self.halt();
        self.reset_queue();
        batch![done, self.save_later()]
    }

    pub(super) fn reset_queue(&mut self) {
        (self.queue, self.index, self.position, self.queue_y) = Default::default();
        (self.source, self.queue_drag) = Default::default();
        self.queue_rest = None;
        self.shuffle = self.shuffle.as_ref().map(|_| Vec::new());
    }

    fn queue_edited(&mut self) -> Effect {
        if self.play_stop.is_some() {
            self.replace_play();
        }
        self.queue_next_refresh();
        self.save_later()
    }

    pub(super) fn save_later(&mut self) -> Effect {
        let song = self.current_song();
        let art = song.map(|s| (self.cover_key(&s.cover).to_owned(), self.bucket(MEDIA_ART)));
        let covers = self.want_covers(art.as_slice());
        if !self.cfg.settings.queue_sync {
            return covers;
        }
        self.saving.dirty = true;
        self.saving.seq += 1;
        let seq = self.saving.seq;
        let save = task(move |a| (seq == a.saving.seq).then(|| a.save_queue()).flatten());
        let save = stoppable(later(SAVE_WAIT, save), &mut self.saving.timer);
        batch![covers, save]
    }

    pub(super) fn save_lock(&mut self) -> Arc<tokio::sync::Mutex<u64>> {
        let server = self.session.as_ref().map(|s| s.server.id.clone());
        let lock = self.saving.locks.entry(server.unwrap_or_default());
        lock.or_default().clone()
    }

    pub(super) fn save_queue(&mut self) -> Effect {
        self.saving.timer = None;
        if !self.cfg.settings.queue_sync || !self.loaded && !self.saving.dirty {
            return None;
        }
        self.saving.seq += 1;
        let (seq, lock) = (self.saving.seq, self.save_lock());
        let (queue, index) = (self.queue.clone(), self.real_at(self.index));
        let position = (self.pos() * 1000.0).round() as u64;
        let save = move |s: Session| async move {
            let mut last = lock.lock().await;
            let old = seq <= *last;
            *last = seq.max(*last);
            if old || queue.iter().any(|s| !s.url.is_empty()) {
                return Ok(());
            }
            let ids = queue.iter().map(|s| &*s.id);
            s.save_queue_ids(ids, index, position).await
        };
        self.call(save, "Could not save the play queue.", move |a, ()| {
            a.saving.dirty &= a.saving.seq != seq;
            None
        })
    }

    pub(super) fn restore(&mut self) -> Effect {
        if !self.cfg.settings.queue_sync {
            return None;
        }
        let (seq, lock) = (self.play_seq, self.save_lock());
        let load = |s: Session| async move {
            let _saved = lock.lock().await;
            let id = s.server.id.clone();
            let order = off(move || read_snapshot::<SavedQueue>("order", &id, 1)).await;
            anyhow::Ok((s.play_queue().await?, order.map(|saved| saved.data)))
        };
        self.ask(load, move |a, saved| {
            let away = saved.as_ref().err().and_then(error_kind);
            a.saving.restore = away == Some(std::io::ErrorKind::NotConnected);
            let fail = "Could not restore the play queue.";
            let ((songs, index, position), order) = match saved {
                Ok(saved) => saved,
                Err(e) => return Some(a.toast(&format!("{fail} {e:#}"))),
            };
            if seq != a.play_seq || !a.cfg.settings.queue_sync {
                return None;
            }
            if !songs.is_empty() && !a.loaded && a.queue.is_empty() {
                (a.index, a.position) = (index, position as f32 / 1000.0);
                a.queue = songs.into();
                let (n, hash) = (a.queue.len(), queue_hash(&a.queue));
                let saved = order.filter(|saved| saved.hash == hash).unwrap_or_default();
                (a.source.page, a.source.name) = (saved.page, saved.name);
                if a.shuffle.is_some() {
                    let found = Some(saved.order).filter(|order| order.len() == n);
                    let found = found.and_then(|order| {
                        Some((order.iter().position(|&row| row as usize == index)?, order))
                    });
                    let (at, order) = found.unwrap_or_else(|| (0, shuffle(0..n, index)));
                    (a.index, a.shuffle) = (at, Some(order));
                }
                a.warm_current(false);
            }
            Some(a.about())
        })
    }
}
