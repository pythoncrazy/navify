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
    pub(super) base: Tracks,
    pub(super) added: Arc<Vec<Song>>,
    pub(super) order: Option<Arc<Vec<u32>>>,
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
    pub(super) fn order(&mut self) -> &mut Arc<Vec<u32>> {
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
    pub(super) fn insert(&mut self, at: usize, songs: Vec<Song>) {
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
    pub(super) fn remove(&mut self, at: usize) {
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

pub(super) fn row32(i: usize) -> u32 {
    u32::try_from(i).expect("queue size")
}

pub(super) fn shuffle(r: std::ops::Range<usize>, first: usize) -> Vec<u32> {
    let mut o: Vec<u32> = r.map(row32).collect();
    fastrand::shuffle(&mut o);
    if let Some(p) = o.iter().position(|&x| x as usize == first) {
        o.swap(0, p);
    }
    o
}
