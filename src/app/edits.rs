use super::*;

pub(super) type PlView = (String, Option<String>, u8, usize, Option<Arc<Vec<u32>>>);
pub(super) type Lists = HashMap<Id, (String, Vec<Id>)>;
pub(super) type Item = ((usize, Id), Option<u8>);
pub(super) type Busy = HashMap<(usize, Id), (usize, Option<u8>, watch::Receiver<()>)>;
pub(super) type EditResult = oneshot::Receiver<Result<(), String>>;
pub(super) type Undo = Box<dyn FnOnce(&mut App) -> Task<Message> + Send>;

impl App {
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

    pub(super) fn pl_rows(&self, key: &str) -> Option<&Arc<Vec<u32>>> {
        self.pl_view.4.as_ref().filter(|_| self.pl_view.0 == key)
    }

    pub(super) fn orig(&self, key: &str, i: usize) -> usize {
        self.pl_rows(key).map_or(i, |v| v[i] as usize)
    }

    pub(super) fn pl_view_of(&self) -> Option<Vec<u32>> {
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

    pub(super) fn edit_pl(&mut self, id: &str, f: impl Fn(&mut Playlist)) {
        let mine = |p: &&mut Playlist| p.id.as_ref() == id;
        self.edit::<Lib>("lib", |l| l.playlists.iter_mut().filter(mine).for_each(f));
    }

    pub(super) fn undo_pl(&self, pid: &str) -> Undo {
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

    pub(super) fn pl_change<F>(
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

    pub(super) fn pl_send(&mut self, pid: Id, add: Vec<Id>, rm: Vec<usize>) -> Task<Message> {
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

    pub(super) fn pl_fresh(&self, id: Id, old: String, n: u8) -> Task<Message> {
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

    pub(super) fn star(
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

    pub(super) fn put<F>(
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
}
