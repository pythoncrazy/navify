use tokio::sync::{oneshot, watch};

use super::*;

pub(super) const ARTISTS: usize = 0;
pub(super) const ALBUMS: usize = 1;
pub(super) const SONGS: usize = 2;
const RATINGS: usize = 3;

pub(super) type Lists = HashMap<Id, (String, Vec<Id>)>;
type ItemKey = (usize, Id);
type Undo = Box<dyn FnOnce(&mut App) -> Task<Message> + Send>;

pub(super) struct PlaylistEdit {
    result: oneshot::Receiver<Result<(), String>>,
    pub(super) reload: bool,
    undo: Undo,
}

pub(super) struct ItemEdit {
    count: usize,
    saved: Option<u8>,
    last: watch::Receiver<()>,
}

struct StarEdit<'a> {
    ids: &'a [Id],
    on: bool,
    positions: &'a mut Vec<usize>,
    changed: Option<&'a mut [bool]>,
}

impl StarEdit<'_> {
    fn apply<T>(self, rows: &mut Vec<T>, items: &mut Vec<T>, id: fn(&T) -> &str, front: bool) {
        let ids = self.ids.iter().enumerate();
        let mut selected: HashMap<&str, usize> = ids.map(|(i, id)| (&**id, i)).collect();
        match (self.changed, self.on) {
            (Some(changed), true) => {
                changed.fill(true);
                for row in rows.iter() {
                    if let Some(i) = selected.remove(id(row)) {
                        changed[i] = false;
                    }
                }
                items.retain(|item| selected.contains_key(id(item)));
                if front {
                    items.reverse();
                    rows.splice(..0, std::mem::take(items));
                } else {
                    rows.append(items);
                }
            }
            (Some(changed), false) => {
                changed.fill(false);
                let mut at = 0;
                items.extend(rows.extract_if(.., |row| {
                    let hit = selected.get(id(row));
                    if let Some(&i) = hit {
                        changed[i] = true;
                        self.positions.push(at);
                    }
                    at += 1;
                    hit.is_some()
                }));
            }
            (None, true) => {
                let mut kept = std::mem::take(rows).into_iter();
                rows.reserve_exact(kept.len() + items.len());
                for (at, item) in self.positions.drain(..).zip(items.drain(..)) {
                    if selected.contains_key(id(&item)) {
                        rows.extend(kept.by_ref().take(at.saturating_sub(rows.len())));
                        rows.push(item);
                    }
                }
                rows.extend(kept);
            }
            (None, false) => rows.retain(|row| !selected.contains_key(id(row))),
        }
    }
}

impl App {
    pub fn playlist(&self, id: &str) -> Option<&Playlist> {
        let lib = self.data::<Lib>("lib");
        lib.and_then(|l| l.playlists.iter().find(|p| *p.id == *id))
            .or_else(|| Some(&self.data::<PlaylistPage>(&format!("playlist:{id}"))?.0))
    }

    pub fn owns(&self, p: &Playlist) -> bool {
        let session = self.session.as_ref();
        p.owner.is_empty() || session.is_some_and(|s| s.server.user == p.owner)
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
        let stars = self.other_stars.get(kind).unwrap_or(&self.starred);
        let like = || Some(self.catalog.as_ref()?.likes.as_ref()?[kind].contains(id));
        stars.get(id).copied().or_else(like)
    }

    pub fn is_starred(&self, id: &str, server: bool) -> bool {
        self.star_state(SONGS, id).unwrap_or(server)
    }

    fn edit_playlist(&mut self, id: &str, edit: impl Fn(&mut Playlist)) {
        let same = |p: &&mut Playlist| *p.id == *id;
        self.edit::<Lib>("lib", |l| {
            l.playlists.iter_mut().filter(same).for_each(edit)
        });
    }

    fn undo_playlist(&self, id: &str) -> Undo {
        let key = format!("playlist:{id}");
        let page = self.cache.get(&key).cloned();
        let lists = self.data::<Lib>("lib").map(|l| l.playlists.iter());
        let row = lists.and_then(|l| l.enumerate().find(|(_, p)| *p.id == *id));
        let row = row.map(|(i, p)| (i, p.clone()));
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

    pub(super) fn create_playlist(&mut self, mut name: String, ids: Vec<Id>) -> Task<Message> {
        self.menu = None;
        if name.is_empty() {
            let n = self.data::<Lib>("lib").map_or(0, |l| l.playlists.len()) + 1;
            name = format!("My Playlist #{n}");
        }
        let create = |s: Session| async move { s.playlist_create(&name, &ids).await };
        self.write(create, |a, playlist| {
            let playlist = match playlist {
                Ok(p) => p,
                Err(e) => return a.toast(&format!("Could not make the playlist. {e}")),
            };
            let route = format!("playlist:{}", playlist.id);
            let name = playlist.name.to_lowercase();
            a.edit::<Lib>("lib", |l| {
                let before = |p: &Playlist| p.name.to_lowercase() < name;
                let at = l.playlists.partition_point(before);
                l.playlists.insert(at, playlist);
            });
            a.nav(route)
        })
    }

    pub(super) fn delete_playlist(&mut self, id: Id) -> Task<Message> {
        (self.menu, self.modal) = (None, None);
        let route = format!("playlist:{id}");
        let undo = self.undo_playlist(&id);
        self.edit::<Lib>("lib", |l| l.playlists.retain(|p| p.id != id));
        self.cache.remove(&route);
        self.dirty.remove(&route);
        let leave = Task::batch((self.route == route).then(|| self.nav("home".into())));
        let (mut history, mut hi) = (Vec::new(), 0);
        for (i, shown) in std::mem::take(&mut self.history).into_iter().enumerate() {
            if shown != route && history.last() != Some(&shown) {
                history.push(shown);
            }
            if i == self.hi {
                hi = history.len() - 1;
            }
        }
        (self.history, self.hi) = (history, hi);
        let delete = |s: Session| async move { s.playlist_delete(&id).await };
        let sent = self.write(delete, |a, result| {
            let Err(e) = result else {
                return Task::none();
            };
            let note = a.toast(&format!("Could not delete the playlist. {e}"));
            Task::batch([undo(a), note])
        });
        Task::batch([leave, sent])
    }

    pub(super) fn edit_details(
        &mut self,
        id: Id,
        name: String,
        comment: String,
        public: bool,
    ) -> Task<Message> {
        (self.menu, self.modal) = (None, None);
        let key = format!("playlist:{id}");
        let undo = self.undo_playlist(&id);
        if self.ctx == key {
            self.source.clone_from(&name);
        }
        let set = |p: &mut Playlist| {
            (p.name, p.comment, p.public) = (name.clone(), comment.clone(), public);
        };
        self.edit_playlist(&id, set);
        self.edit::<PlaylistPage>(&key, |(p, _)| set(p));
        let pid = id.clone();
        let send = |s: Session| async move {
            let (name, comment) = (Some(name.as_str()), Some(comment.as_str()));
            s.playlist_update(&pid, name, comment, Some(public), &[], &[])
                .await
        };
        self.change_playlist(id, undo, false, 0, send)
    }

    pub(super) fn add_page(&mut self, route: String, id: Id) -> Task<Message> {
        const EMPTY: &str = "Nothing to add.";
        self.menu = None;
        let add = move |a: &mut App, songs: Vec<Id>, name| {
            if songs.is_empty() {
                return a.toast(EMPTY);
            }
            a.update(match id.is_empty() {
                true => Message::PlNew(name, songs),
                false => Message::PlAdd(id, songs),
            })
        };
        if let Some((songs, name)) = self.songs_of(&route)
            && !songs.0.is_empty()
            && !self.partial(&route)
        {
            let songs = songs.iter().filter(|s| !s.is_dir);
            let (ids, name) = (songs.map(|s| s.id.clone()).collect(), name.to_owned());
            return add(self, ids, name);
        }
        let fail = "Could not add the songs.";
        self.load_songs(route, false, EMPTY, fail, move |a, songs, name| {
            add(a, songs.into_iter().map(|s| s.id).collect(), name)
        })
    }

    pub(super) fn remove_rows(&mut self, mut rows: Vec<(usize, Id)>) -> Task<Message> {
        let Some(id) = self.route.strip_prefix("playlist:").map(Arc::from) else {
            return Task::none();
        };
        rows.sort_unstable();
        rows.dedup();
        let page = self.data::<PlaylistPage>(&self.route);
        let song = |i: usize| page.and_then(|p| p.1.get(i));
        rows.retain(|(i, id)| song(*i).is_some_and(|s| s.id == *id));
        if rows.is_empty() {
            return Task::none();
        }
        self.deselect();
        let rows = rows.into_iter().map(|row| row.0).collect();
        self.change_rows(id, Vec::new(), rows)
    }

    fn change_playlist<F>(
        &mut self,
        id: Id,
        undo: Undo,
        reload: bool,
        cover_checks: u8,
        send: impl FnOnce(Session) -> F,
    ) -> Task<Message>
    where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let key = format!("playlist:{id}");
        let old_cover = self.playlist(&id).map(|p| p.cover.clone());
        let loading = self.pending.contains(&format!("{key}#0"));
        if loading {
            self.asked.insert(key.clone(), None);
        }
        let (earlier, again, undo) = match self.dirty.remove(&key) {
            Some(edit) => (Some(edit.result), edit.reload, edit.undo),
            None => (None, false, undo),
        };
        let (done, result) = oneshot::channel();
        let edit = PlaylistEdit {
            result,
            reload: reload || loading || again,
            undo,
        };
        self.dirty.insert(key.clone(), edit);
        let send = |s| {
            let send = send(s);
            async move {
                let change = async {
                    if let Some(earlier) = earlier {
                        earlier
                            .await
                            .map_err(|_| "An earlier playlist change stopped.")??;
                    }
                    send.await.map_err(|e| e.to_string())
                };
                let _ = done.send(change.await);
                Ok(())
            }
        };
        self.write(send, move |a, _| {
            let last = a.dirty.get_mut(&key).map(|edit| edit.result.try_recv());
            let Some(Ok(result)) = last else {
                return Task::none();
            };
            let edit = a.dirty.remove(&key).expect("the edit is pending");
            if let Err(e) = result {
                let note = a.toast(&format!("Could not change the playlist. {e}"));
                return Task::batch([(edit.undo)(a), note]);
            }
            let page = edit.reload.then(|| {
                a.stale.insert(key.clone());
                a.request(&key, 0)
            });
            let cover = a.check_cover(id, old_cover.unwrap_or_default(), cover_checks);
            Task::batch(page.into_iter().chain([cover]))
        })
    }

    pub(super) fn change_rows(&mut self, id: Id, add: Vec<Id>, rm: Vec<usize>) -> Task<Message> {
        self.menu = None;
        let undo = self.undo_playlist(&id);
        let key = format!("playlist:{id}");
        let found: Vec<&Song> = self.find_songs(&add).flatten().collect();
        let count = found.len();
        let duration: f32 = found.iter().map(|s| s.duration).sum();
        let cached = self.cache.get(&key);
        let songs: Vec<Song> = match cached.is_some_and(|(_, p)| p.is::<PlaylistPage>()) {
            true => found.into_iter().cloned().collect(),
            false => Vec::new(),
        };
        let old = self.stale.contains(&key) || self.pending.contains(&format!("{key}#0"));
        let page = self.data::<PlaylistPage>(&key);
        let page = page.filter(|_| old && !rm.is_empty());
        let expected: Option<Vec<Id>> = page.map(|p| p.1.iter().map(|s| s.id.clone()).collect());
        let mut total = None;
        self.edit::<PlaylistPage>(&key, |(p, rows)| {
            let mut row = 0..;
            rows.retain(|_| row.next().is_some_and(|i| rm.binary_search(&i).is_err()));
            rows.extend(songs);
            p.song_count = rows.len() as u32;
            p.duration = rows.iter().map(|s| s.duration).sum();
            total = Some((p.song_count, p.duration));
        });
        self.edit_playlist(&id, |p| {
            (p.song_count, p.duration) =
                total.unwrap_or((p.song_count + count as u32, p.duration + duration));
        });
        self.edit::<Lists>("lists", |l| drop(l.remove(&id)));
        let verb = ["Removed from", "Added to"][usize::from(rm.is_empty())];
        let name = self.playlist(&id).map_or("", |p| &p.name);
        let note = format!("{verb} {name}.");
        let (pid, missing) = (id.clone(), count < add.len());
        let send = |s: Session| async move {
            if let Some(expected) = expected {
                let (_, songs) = s.playlist(&pid).await?;
                let same = songs.iter().map(|s| &s.id).eq(&expected);
                anyhow::ensure!(same, "The playlist changed on the server.");
            }
            s.playlist_update(&pid, None, None, None, &add, &rm).await
        };
        let sent = self.change_playlist(id, undo, missing, 3, send);
        Task::batch([sent, self.toast(&note)])
    }

    fn check_cover(&self, id: Id, old: Arc<str>, tries: u8) -> Task<Message> {
        fn hash(cover: &str) -> &str {
            cover.split_once('#').map_or("", |x| x.1)
        }
        let check = move |a: &mut App, playlists: Vec<Playlist>| {
            let key = format!("playlist:{id}");
            let busy = a.dirty.contains_key(&key);
            let new = playlists.iter().find(|p| p.id == id && !busy);
            if let Some(new) = new {
                a.edit::<PlaylistPage>(&key, |(p, _)| p.cover.clone_from(&new.cover));
                a.edit_playlist(&id, |p| p.clone_from(new));
            }
            let same = busy || new.is_some_and(|p| hash(&p.cover) == hash(&old));
            let again = a.session.clone().filter(|_| tries > 0 && same);
            Task::batch(again.map(|s| {
                let check = reply(s, move |a| a.check_cover(id, old, tries - 1));
                later(2.0, check)
            }))
        };
        let load = |s: Session| async move { s.playlists().await };
        self.call(load, "Could not load the playlists.", check)
    }

    pub(super) fn set_starred(&mut self, kind: usize, mut ids: Vec<Id>, on: bool) -> Task<Message> {
        self.menu = None;
        if self.route == "liked" && !on && kind == SONGS {
            self.deselect();
            self.hover.take_if(|h| h.starts_with("liked#"));
        }
        let mut seen = HashSet::new();
        ids.retain(|id| seen.insert(id.clone()));
        let mut items = Trio::default();
        let artist = |id: &Id| {
            let mut artist = self.find_artist(id)?.clone();
            let was = std::mem::replace(&mut artist.starred, true);
            items.0.extend(on.then_some(artist));
            Some(was)
        };
        let album = |id: &Id| {
            let mut album = self.find_album(id)?;
            let was = std::mem::replace(&mut album.starred, true);
            items.1.extend(on.then_some(album));
            Some(was)
        };
        let song = |song: Option<&Song>| {
            let mut song = song?.clone();
            let was = std::mem::replace(&mut song.starred, true);
            items.2.extend(on.then_some(song));
            Some(was)
        };
        let was: Vec<_> = match kind {
            ARTISTS => ids.iter().map(artist).collect(),
            ALBUMS => ids.iter().map(album).collect(),
            _ => self.find_songs(&ids).map(song).collect(),
        };
        let was = ids.iter().zip(was);
        let mut changed: Vec<_> = was
            .map(|(id, was)| self.star_state(kind, id).or(was) != Some(on))
            .collect();
        let mut positions = Vec::new();
        let edit = StarEdit {
            ids: &ids,
            on,
            positions: &mut positions,
            changed: Some(&mut changed),
        };
        self.star(kind, &mut items, edit);
        let was = changed.iter().map(|changed| Some(u8::from(on != *changed)));
        let edited = ids.iter().map(|id| (kind, id.clone())).zip(was).collect();
        let mut kinds: [Vec<Id>; 3] = Default::default();
        kinds[SONGS - kind] = ids;
        let send = |s: Session| async move { s.star(&kinds, on).await };
        let fail = "Could not update Your Library.";
        self.change_items(edited, on.into(), send, fail, move |a, back| {
            let ids: Vec<_> = back.into_iter().map(|((_, id), _)| id).collect();
            let edit = StarEdit {
                ids: &ids,
                on: !on,
                positions: &mut positions,
                changed: None,
            };
            a.star(kind, &mut items, edit);
        })
    }

    fn star(&mut self, kind: usize, items: &mut Trio, edit: StarEdit) {
        if edit.ids.is_empty() {
            return;
        }
        let stars = self.other_stars.get_mut(kind).unwrap_or(&mut self.starred);
        stars.extend(edit.ids.iter().map(|id| (id.clone(), edit.on)));
        self.edit::<Lib>("lib", |l| {
            l.seen.clear();
            match kind {
                ARTISTS => edit.apply(&mut l.artists, &mut items.0, |a| &a.id, false),
                ALBUMS => edit.apply(&mut l.albums, &mut items.1, |a| &a.id, false),
                _ => {
                    l.duration.take();
                    edit.apply(Arc::make_mut(&mut l.songs), &mut items.2, |s| &s.id, true);
                }
            }
        });
    }

    pub(super) fn set_rating(&mut self, id: Id, rating: u8) -> Task<Message> {
        let old = self.ratings.insert(id.clone(), rating);
        self.edit::<Lib>("lib", |l| l.seen.clear());
        self.menu = None;
        let edited = vec![((RATINGS, id.clone()), old)];
        let send = |s: Session| async move { s.rate(&id, rating).await };
        let fail = "Could not set the rating.";
        self.change_items(edited, rating, send, fail, |a, back| {
            for ((_, id), old) in back {
                match old {
                    Some(old) => a.ratings.insert(id, old),
                    None => a.ratings.remove(&id),
                };
            }
        })
    }

    pub(super) fn write<T, F>(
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
        self.ask(send, move |a, result| {
            a.writes -= 1;
            let done = done(a, result);
            if a.writes > 0 || a.pending.contains("lib#0") || a.asked.remove("lib").is_none() {
                return done;
            }
            a.stale.insert("lib".into());
            Task::batch([done, a.request("lib", 0)])
        })
    }

    fn change_items<F>(
        &mut self,
        items: Vec<(ItemKey, Option<u8>)>,
        to: u8,
        send: impl FnOnce(Session) -> F,
        fail: &'static str,
        undo: impl FnOnce(&mut App, Vec<(ItemKey, Option<u8>)>) + Send + 'static,
    ) -> Task<Message>
    where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let (done, last) = watch::channel(());
        let mut earlier = Vec::new();
        for (key, was) in &items {
            let edit = self.busy.entry(key.clone()).or_insert_with(|| ItemEdit {
                count: 0,
                saved: *was,
                last: last.clone(),
            });
            if edit.count > 0 {
                earlier.push(std::mem::replace(&mut edit.last, last.clone()));
            }
            edit.count += 1;
        }
        let send = |s| {
            let send = send(s);
            async move {
                for mut edit in earlier {
                    let _ = edit.changed().await;
                }
                send.await
            }
        };
        self.write(send, move |a, result| {
            drop(done);
            let mut back = Vec::new();
            for (key, _) in items {
                let edit = a.busy.get_mut(&key).expect("a pending item");
                edit.count -= 1;
                if result.is_ok() {
                    edit.saved = Some(to);
                }
                let saved = edit.saved;
                if edit.count == 0 {
                    a.busy.remove(&key);
                    back.extend((saved != Some(to)).then_some((key, saved)));
                }
            }
            let Err(e) = result else {
                return Task::none();
            };
            undo(a, back);
            a.toast(&format!("{fail} {e}"))
        })
    }
}
