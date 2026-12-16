use super::*;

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
pub(super) enum Tracks {
    #[default]
    Empty,
    Catalog(Arc<Trio>),
    Album(Arc<AlbumPage>),
    Playlist(Arc<PlaylistPage>),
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
    pub(super) base: Tracks,
    added: Arc<Vec<Song>>,
    pub(super) order: Option<Arc<Vec<u32>>>,
}

#[derive(Default)]
pub(super) struct QueueSave {
    pub(super) seq: u64,
    pub(super) dirty: bool,
    pub(super) timer: Timer,
    locks: HashMap<String, Arc<tokio::sync::Mutex<u64>>>,
}

impl QueueSave {
    pub(super) fn cancel(&mut self) {
        self.seq += 1;
        (self.timer, self.dirty) = (None, false);
    }
}

impl From<Vec<Song>> for Queue {
    fn from(songs: Vec<Song>) -> Self {
        Self {
            base: Tracks::Songs(Arc::new(songs)),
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
    pub fn len(&self) -> usize {
        let songs = || self.base.as_ref().len() + self.added.len();
        self.order.as_ref().map_or_else(songs, |order| order.len())
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub(super) fn order(&mut self) -> &mut Vec<u32> {
        let n = self.len();
        let order = self.order.get_or_insert_with(|| Arc::new(range(n)));
        Arc::make_mut(order)
    }
    fn row(&self, i: usize) -> Option<usize> {
        match &self.order {
            Some(order) => order.get(i).map(|&row| row as usize),
            None => Some(i),
        }
    }
    pub fn get(&self, i: usize) -> Option<&Song> {
        let (row, base) = (self.row(i)?, self.base.as_ref());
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
        let start = self.base.as_ref().len() + self.added.len();
        if at != self.len() || self.order.is_some() {
            let rows = row32(start)..row32(start + songs.len());
            self.order().splice(at..at, rows);
        }
        if self.added.is_empty() {
            self.added = Arc::new(songs);
        } else {
            Arc::make_mut(&mut self.added).extend(songs);
        }
    }
    pub(super) fn remove(&mut self, at: usize) {
        let base = self.base.as_ref().len();
        let row = self.order().remove(at) as usize;
        if row < base {
            return;
        }
        let added = Arc::make_mut(&mut self.added);
        added.swap_remove(row - base);
        let old = base + added.len();
        if row != old {
            let mut order = self.order().iter_mut();
            *order.find(|i| **i == row32(old)).expect("moved song") = row32(row);
        }
    }
    pub(crate) fn is_row(&self, at: usize, rows: &Rows<'_, Song>, n: usize) -> bool {
        let Some(song) = rows.get(n) else {
            return false;
        };
        let base = std::ptr::eq(rows.0, self.base.as_ref());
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

    pub(super) fn next_index(&self, manual: bool) -> Option<usize> {
        let (i, len) = (self.index, self.queue.len());
        if self.repeat == 2 && !manual {
            return (i < len).then_some(i);
        }
        let wrap = (self.repeat >= 1 && len > 0).then_some(0);
        (i + 1 < len).then_some(i + 1).or(wrap)
    }

    pub(super) fn queue_next_refresh(&self) {
        let Some(player) = &self.player else {
            return;
        };
        let song = |i| &self.queue[self.real_at(i)];
        let next = self.next_index(false).filter(|&next| {
            let stations = [next, self.index].iter().any(|&i| !song(i).url.is_empty());
            !stations && self.sleep != Some(None)
        });
        player.queue_next(next.map(|i| self.track(song(i))));
    }

    pub fn repeat(&mut self) {
        self.repeat = (self.repeat + 1) % 3;
        self.queue_next_refresh();
    }

    pub(super) fn toggle_shuffle(&mut self) -> Task<Message> {
        self.qmove = None;
        let current = self.current_song().map_or(0, |_| self.real_at(self.index));
        (self.shuffle, self.index) = match self.shuffle {
            Some(_) => (None, current),
            None => (Some(shuffle(0..self.queue.len(), current)), 0),
        };
        self.queue_next_refresh();
        match self.queue.is_empty() {
            true => Task::none(),
            false => self.save_later(),
        }
    }

    pub(super) fn kept(&self) -> impl FnMut(&Song) -> bool + use<> {
        let words = self.cfg.settings.queue_skip.to_lowercase();
        let words = words.split(',').map(str::trim).filter(|w| !w.is_empty());
        let words: Vec<String> = words.map(String::from).collect();
        let mut lower = String::new();
        move |s| {
            let skipped = |text: &str| {
                lower.clear();
                if text.is_ascii() {
                    lower.push_str(text);
                    lower.make_ascii_lowercase();
                } else {
                    lower = text.to_lowercase();
                }
                words.iter().any(|word| lower.contains(word))
            };
            words.is_empty()
                || ![&*s.title, &s.artist, &s.album, &s.genre]
                    .into_iter()
                    .any(skipped)
        }
    }

    pub(super) fn add_to_queue(&mut self, mut songs: Vec<Song>, next: bool) -> Task<Message> {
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
        let (len, added) = (self.queue.len(), songs.len());
        let at = match self.current_song() {
            Some(_) if next => self.real_at(self.index) + 1,
            _ => len,
        };
        self.queue.insert(at, songs);
        if let Some(order) = &mut self.shuffle {
            for row in order.iter_mut().filter(|row| **row >= row32(at)) {
                *row += row32(added);
            }
            let end = order.len();
            let (position, rows) = match next {
                true => (
                    (self.index + 1).min(end),
                    (at..at + added).map(row32).collect(),
                ),
                false => (end, shuffle(at..at + added, usize::MAX)),
            };
            order.splice(position..position, rows);
        }
        Task::batch([self.queue_edited(), self.toast("Added to queue")])
    }

    pub(super) fn remove_from_queue(&mut self, i: usize) -> Task<Message> {
        (self.qmove, self.menu) = (None, None);
        if i >= self.queue.len() || i == self.index {
            return Task::none();
        }
        let removed = self.real_at(i);
        self.queue.remove(removed);
        if let Some(order) = &mut self.shuffle {
            order.remove(i);
            let later = order.iter_mut().filter(|row| **row > row32(removed));
            later.for_each(|row| *row -= 1);
        }
        self.index -= usize::from(i < self.index);
        self.queue_edited()
    }

    pub fn q_drop(&mut self) -> Task<Message> {
        let Some((from, to)) = self.qmove.take() else {
            return Task::none();
        };
        let (first, last) = (from.min(to), from.max(to));
        if from == to || first <= self.index || last >= self.queue.len() {
            return Task::none();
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

    pub fn q_clear(&mut self) -> Task<Message> {
        self.replace_play();
        let done = self.halt();
        (self.queue, self.index, self.position) = Default::default();
        (self.ctx, self.source, self.qmove) = Default::default();
        self.queue_y = 0.0;
        self.shuffle = self.shuffle.as_ref().map(|_| Vec::new());
        Task::batch([done, self.save_later()])
    }

    fn queue_edited(&mut self) -> Task<Message> {
        if self.play_stop.is_some() {
            self.replace_play();
        }
        self.queue_next_refresh();
        self.save_later()
    }

    pub(super) fn save_later(&mut self) -> Task<Message> {
        let art = self
            .current_song()
            .map(|s| (self.cover_key(&s.cover).to_owned(), self.bucket(MEDIA_ART)));
        let covers = self.want_covers(art.as_slice());
        if !self.cfg.settings.queue_sync {
            return covers;
        }
        self.saving.dirty = true;
        self.saving.seq += 1;
        let seq = self.saving.seq;
        let save = task(move |a| Task::batch((seq == a.saving.seq).then(|| a.save_queue())));
        let wait = stoppable(later(5.0, save), &mut self.saving.timer);
        Task::batch([covers, wait])
    }

    pub(super) fn save_lock(&mut self) -> Arc<tokio::sync::Mutex<u64>> {
        let server = self.session.as_ref().map(|s| s.server.id.clone());
        let lock = self.saving.locks.entry(server.unwrap_or_default());
        lock.or_default().clone()
    }

    pub(super) fn save_queue(&mut self) -> Task<Message> {
        self.saving.timer = None;
        if !self.cfg.settings.queue_sync || !self.loaded && !self.saving.dirty {
            return Task::none();
        }
        self.saving.seq += 1;
        let (seq, lock) = (self.saving.seq, self.save_lock());
        let (queue, index) = (self.queue.clone(), self.real_at(self.index));
        let position = (self.pos() * 1000.0).round() as u64;
        let save = move |s: Session| async move {
            let mut last = lock.lock().await;
            if seq <= *last {
                return Ok(());
            }
            *last = seq;
            if queue.iter().any(|s| !s.url.is_empty()) {
                return Ok(());
            }
            let ids = queue.iter().map(|s| &*s.id);
            s.save_queue_ids(ids, index, position).await
        };
        self.call(save, "Could not save the play queue.", move |a, ()| {
            a.saving.dirty &= a.saving.seq != seq;
            Task::none()
        })
    }

    pub(super) fn restore(&mut self) -> Task<Message> {
        if !self.cfg.settings.queue_sync || self.shot.is_some() {
            return Task::none();
        }
        let (seq, lock) = (self.play_seq, self.save_lock());
        let load = |s: Session| async move {
            let _saved = lock.lock().await;
            s.play_queue().await
        };
        let set = move |a: &mut App, (songs, index, position): (Vec<Song>, usize, u64)| {
            if seq != a.play_seq || !a.cfg.settings.queue_sync {
                return Task::none();
            }
            if !songs.is_empty() && !a.loaded && a.queue.is_empty() {
                (a.index, a.position) = (index, position as f32 / 1000.0);
                if let Some(order) = &mut a.shuffle {
                    *order = shuffle(0..songs.len(), index);
                    a.index = 0;
                }
                a.queue = songs.into();
                a.ready(false);
            }
            a.about()
        };
        self.call(load, "Could not restore the play queue.", set)
    }
}
