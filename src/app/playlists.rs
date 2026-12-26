use tokio::sync::oneshot;

use super::*;

const COVER_CHECKS: u8 = 3;
const COVER_WAIT: f32 = 2.0;
const DRAG_PX: f32 = 6.0;

pub struct TrackDrag {
    pub key: String,
    pub row: usize,
    pub rows: Vec<usize>,
    pub ids: Vec<Id>,
    pub origin: (f32, f32),
    pub active: bool,
    defer_pick: bool,
}

pub(super) type Lists = HashMap<Id, (String, Vec<Id>)>;
type Snap = (Option<AnyData>, Option<String>, Option<(usize, Playlist)>);
type EditRx = oneshot::Receiver<Result<(), (usize, String)>>;

pub(super) struct PlaylistEdit {
    result: EditRx,
    pub(super) reload: bool,
    pub(super) cover_checks: u8,
    undo: Vec<Snap>,
}

#[derive(Default)]
pub struct PlaylistForm {
    pub name: String,
    pub description: Option<text_editor::Content>,
    pub public: bool,
}

impl App {
    pub fn playlist(&self, id: &str) -> Option<&Playlist> {
        self.data::<Lib>("lib")
            .and_then(|l| l.playlists.iter().find(|p| *p.id == *id))
            .or_else(|| Some(&self.data::<PlaylistPage>(&format!("playlist:{id}"))?.0))
    }

    pub(crate) fn playlist_ids(&self, id: &str) -> Option<impl Iterator<Item = &Id>> {
        let page = self.pages.get(&format!("playlist:{id}"));
        let (songs, ids) = match page.and_then(|p| p.downcast_ref::<PlaylistPage>()) {
            Some((_, songs)) => (songs.as_slice(), &[][..]),
            None => {
                let (changed, ids) = self.data::<Lists>("lists")?.get(id)?;
                let fresh = !changed.is_empty() && self.playlist(id)?.changed == *changed;
                (&[][..], fresh.then_some(ids.as_slice())?)
            }
        };
        Some(songs.iter().map(|s| &s.id).chain(ids))
    }

    pub fn owns(&self, p: &Playlist) -> bool {
        let session = self.session.as_ref();
        p.owner.is_empty() || session.is_some_and(|s| s.server.user.eq_ignore_ascii_case(&p.owner))
    }

    pub(crate) fn edits(&self, p: &Playlist) -> bool {
        self.owns(p) && p.rules.is_null()
    }

    pub(crate) fn owns_playlist(&self, key: &str) -> bool {
        let id = key.strip_prefix("playlist:");
        id.is_some_and(|id| self.playlist(id).is_some_and(|p| self.edits(p)))
    }

    pub(crate) fn is_dragging_tracks(&self) -> bool {
        self.track_drag.as_ref().is_some_and(|d| d.active)
    }

    pub(crate) fn can_reorder_playlist(&self, key: &str) -> bool {
        let q = self.search.page.as_deref().unwrap_or("").trim();
        let ok = key == self.route && self.owns_playlist(key) && self.playlist_sort == 0;
        ok && q.is_empty()
            && self.playlist_rows(key).is_none()
            && self.pages.cache.contains_key(key)
    }

    pub(crate) fn press_row(&mut self, key: String, row: usize, mods: Modifiers) {
        self.track_drag = None;
        let down = DOWN.load(Relaxed);
        let in_multi = mods.is_empty()
            && self.selection.is_in(&key)
            && self.selection.rows.contains(&row)
            && self.selection.rows.len() > 1;
        if !(down && in_multi) {
            self.pick_row(key.clone(), row, mods);
        }
        if !down || !mods.is_empty() {
            return;
        }
        let Some((songs, ..)) = self.songs_of(&key) else {
            return;
        };
        let rows = either(in_multi, self.selection.rows.to_vec(), vec![row]);
        let ids: Vec<Id> = rows
            .iter()
            .filter_map(|&r| songs.get(r).filter(|s| !s.is_dir && s.url.is_empty()))
            .map(|s| s.id.clone())
            .collect();
        if !ids.is_empty() {
            self.track_drag = Some(TrackDrag {
                key,
                row,
                rows,
                ids,
                origin: cursor(),
                active: false,
                defer_pick: in_multi,
            });
        }
    }

    pub(super) fn move_track_drag(&mut self, x: f32, y: f32) {
        if DOWN.load(Relaxed)
            && let Some(drag) = &mut self.track_drag
            && !drag.active
            && (x - drag.origin.0).hypot(y - drag.origin.1) >= DRAG_PX
        {
            drag.active = true;
        }
    }

    pub(super) fn drop_track(&mut self) -> Effect {
        let drag = self.track_drag.take()?;
        if !drag.active {
            if drag.defer_pick {
                self.pick_row(drag.key, drag.row, Modifiers::empty());
            }
            return None;
        }
        let hover = self.hover.as_deref()?;
        if let Some(id) = hover.strip_prefix("lib:playlist:")
            && self.owns_playlist(&format!("playlist:{id}"))
        {
            return self.handle(Message::AddToPlaylist(id.into(), drag.ids));
        }
        let target = self.can_reorder_playlist(&drag.key).then(|| {
            hover
                .strip_prefix(&drag.key)?
                .strip_prefix('#')?
                .parse()
                .ok()
        })??;
        let id: Id = drag.key.strip_prefix("playlist:")?.into();
        let (rows, after) = (drag.rows, target > drag.row);
        let (key, undo) = self.snap(&id);
        let (p, songs) = self.data::<PlaylistPage>(&key)?;
        let len = songs.len();
        let complete = len > 1 && (p.song_count == 0 || p.song_count as usize == len);
        let ok = complete
            && !rows.is_empty()
            && rows.iter().all(|&r| r < len)
            && target < len
            && !rows.contains(&target);
        ok.then_some(())?;
        let insert_at = target - rows.partition_point(|&r| r < target) + usize::from(after);
        let contiguous = rows[rows.len() - 1] - rows[0] + 1 == rows.len();
        (!(contiguous && insert_at == rows[0])).then_some(())?;
        let expected = self.stale_ids(&key);
        let anchor_pos = self
            .selection
            .at
            .as_ref()
            .and_then(|(_, r)| rows.iter().position(|x| x == r))
            .unwrap_or(0);
        self.edit::<PlaylistPage>(&key, |(_, list)| {
            let mut i = 0..;
            let moved: Vec<_> = list
                .extract_if(.., |_| rows.binary_search(&i.next().unwrap()).is_ok())
                .collect();
            list.splice(insert_at..insert_at, moved);
        });
        if self.selection.is_in(&key) {
            let next = select::RowSet((insert_at..insert_at + rows.len()).collect());
            let a = Some(insert_at + anchor_pos);
            self.move_picked(key.clone(), next, [a, a, None]);
        }
        let songs = &self.data::<PlaylistPage>(&key)?.1;
        let new_ids: Vec<Id> = songs.iter().map(|s| s.id.clone()).collect();
        let pid = id.clone();
        let send = |s: Session| async move { s.playlist_reorder(&pid, &new_ids).await };
        self.change_playlist(id, (key, undo), (false, COVER_CHECKS), expected, send)
    }

    fn stale_ids(&self, key: &str) -> Option<Vec<Id>> {
        let stale = !self.pages.cache.get(key).is_some_and(CachedPage::is_fresh)
            || self.pages.is_loading(key);
        let songs = &self.data::<PlaylistPage>(key).filter(|_| stale)?.1;
        Some(songs.iter().map(|s| s.id.clone()).collect())
    }

    fn edit_playlist(&mut self, id: &str, edit: impl Fn(&mut Playlist)) {
        let same = |p: &&mut Playlist| *p.id == *id;
        let edit = |l: &mut Lib| l.playlists.iter_mut().filter(same).for_each(edit);
        self.edit("lib", edit);
    }

    fn take_edit(&mut self, key: &str, undo: Snap) -> (Option<EditRx>, bool, u8, Vec<Snap>) {
        let loading = self.pages.is_loading(key);
        if loading {
            self.pages.outdated.insert(key.into());
        }
        let edit = self.edits.playlists.remove(key);
        let edit = edit.map(|e| (Some(e.result), e.reload, e.cover_checks, e.undo));
        let (earlier, reload, checks, mut undos) = edit.unwrap_or_default();
        undos.push(undo);
        (earlier, reload || loading, checks, undos)
    }

    fn snap(&self, id: &str) -> (String, Snap) {
        let key = format!("playlist:{id}");
        let page = self.pages.get(&key).cloned();
        let shown = (self.source.page == key).then(|| self.source.name.clone());
        let lists = self.data::<Lib>("lib").map(|l| l.playlists.iter());
        let row = lists.and_then(|l| l.enumerate().find(|(_, p)| *p.id == *id));
        (key, (page, shown, row.map(|(i, p)| (i, p.clone()))))
    }

    fn rollback(&mut self, key: &str, undos: Vec<Snap>, from: usize, e: String) -> Effect {
        for (page, shown, row) in undos.into_iter().skip(from).rev() {
            if let Some(old) = shown.filter(|_| self.source.page == key) {
                self.source.name = old;
            }
            if let Some((i, p)) = row {
                self.edit::<Lib>("lib", |l| {
                    l.playlists.retain(|x| x.id != p.id);
                    l.playlists.insert(i.min(l.playlists.len()), p);
                });
            }
            if let Some(page) = page {
                self.replace_rows(key.into(), page);
            }
        }
        self.pages.mark_stale("lib");
        self.pages.mark_stale(key);
        let shown = (self.route == key).then(|| self.request(key, 0)).flatten();
        let note = self.toast(&format!("Could not {e}"));
        batch![self.request("lib", 0), shown, note]
    }

    pub(crate) fn create_playlist(&mut self, mut name: String, ids: Vec<Id>) -> Effect {
        self.menu = None;
        if name.is_empty() {
            let n = self.data::<Lib>("lib").map_or(0, |l| l.playlists.len()) + 1;
            name = format!("My Playlist #{n}");
        }
        let create = |s: Session| async move { s.playlist_create(&name, &ids).await };
        self.write(create, |a, playlist| {
            let playlist = match playlist {
                Ok(p) => p,
                Err(e) => return Some(a.toast(&format!("Could not make the playlist. {e}"))),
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

    pub(crate) fn delete_playlist(&mut self, id: Id) -> Effect {
        (self.menu, self.modal) = (None, None);
        let (route, undo) = self.snap(&id);
        self.edit::<Lib>("lib", |l| l.playlists.retain(|p| p.id != id));
        self.pages.cache.remove(&route);
        let (earlier, _, _, undos) = self.take_edit(&route, undo);
        *self.edits.playlist_steps.entry(id.clone()).or_default() += 1;
        let step = undos.len() - 1;
        let leave = (self.route == route).then(|| self.nav("home".into()));
        self.history.remove(&route);
        let pid = id.clone();
        let delete = |s: Session| async move {
            let failed = match earlier {
                Some(rx) => rx.await.map_or(Some(0), |done| Some(done.err()?.0)),
                None => None,
            };
            anyhow::Ok((failed, s.playlist_delete(&pid).await))
        };
        let sent = self.write(delete, move |a, result| match result.ok()? {
            (_, Ok(())) => {
                a.edit::<Lists>("lists", |l| drop(l.remove(&id)));
                None
            }
            (failed, Err(e)) => {
                let msg = format!("delete the playlist. {e}");
                a.rollback(&route, undos, failed.unwrap_or(step), msg)
            }
        });
        batch![leave.flatten(), sent]
    }

    pub(crate) fn edit_info(
        &mut self,
        (id, name, text, pub_): (Id, String, String, bool),
    ) -> Effect {
        (self.menu, self.modal) = (None, None);
        let (key, undo) = self.snap(&id);
        if self.source.page == key {
            self.source.name.clone_from(&name);
        }
        let set = |p: &mut Playlist| {
            (p.name, p.comment, p.public) = (name.clone(), text.clone(), pub_);
        };
        self.edit_playlist(&id, set);
        self.edit::<PlaylistPage>(&key, |(p, _)| set(p));
        let pid = id.clone();
        let send = |s: Session| async move {
            let (name, text, public) = (Some(name.as_str()), Some(text.as_str()), Some(pub_));
            s.playlist_update(&pid, name, text, public, &[], &[]).await
        };
        self.change_playlist(id, (key, undo), (false, 0), None, send)
    }

    pub(crate) fn add_page(&mut self, (route, id): (String, Id)) -> Effect {
        self.menu = None;
        let add = move |a: &mut App, songs: Vec<Song>, name| {
            let songs = songs.into_iter().map(|s| s.id).collect();
            match id.is_empty() {
                true => a.create_playlist(name, songs),
                false => a.handle(Message::AddToPlaylist(id, songs)),
            }
        };
        self.load_songs(route, false, true, "Could not add the songs.", add)
    }

    fn change_playlist<F: Reply<()>>(
        &mut self,
        id: Id,
        (key, undo): (String, Snap),
        (reload, cover_checks): (bool, u8),
        expected: Option<Vec<Id>>,
        send: impl FnOnce(Session) -> F,
    ) -> Effect {
        let old_cover = self.playlist(&id).map(|p| p.cover.clone());
        let (earlier, again, checks, undo) = self.take_edit(&key, undo);
        let (step, (done, result)) = (undo.len() - 1, oneshot::channel());
        let edit = PlaylistEdit {
            result,
            reload: reload || again,
            cover_checks: cover_checks.max(checks),
            undo,
        };
        self.edits.playlists.insert(key.clone(), edit);
        *self.edits.playlist_steps.entry(id.clone()).or_default() += 1;
        let check_id = id.clone();
        let send = |s: Session| {
            let fut = send(s.clone());
            async move {
                let change = async {
                    if let Some(rx) = earlier {
                        let stopped = String::from("An earlier playlist change stopped.");
                        rx.await.map_err(|_| (0, stopped))??;
                    }
                    if let Some(expected) = expected {
                        let (_, songs) = s
                            .playlist(&check_id)
                            .await
                            .map_err(|e| (step, e.to_string()))?;
                        if !songs.iter().map(|s| &s.id).eq(&expected) {
                            return Err((step, "The playlist changed on the server.".into()));
                        }
                    }
                    fut.await.map_err(|e| (step, e.to_string()))
                };
                let _ = done.send(change.await);
                Ok(())
            }
        };
        self.write(send, move |a, _| {
            *a.edits.playlist_steps.entry(id.clone()).or_default() += 1;
            let result = a.edits.playlists.get_mut(&key)?.result.try_recv().ok()?;
            let edit = a.edits.playlists.remove(&key).expect("the edit is pending");
            if let Err((step, e)) = result {
                assert!(step < edit.undo.len(), "an undo for each change");
                return a.rollback(&key, edit.undo, step, format!("change the playlist. {e}"));
            }
            let page = edit.reload.then(|| a.refetch(&key));
            let cover = (edit.cover_checks > 0 && a.native())
                .then(|| a.check_cover(id, old_cover.unwrap_or_default(), edit.cover_checks));
            batch![page.flatten(), cover.flatten()]
        })
    }

    fn step(&self, id: &str) -> usize {
        self.edits.playlist_steps.get(id).copied().unwrap_or(0)
    }

    pub(super) fn add_to_playlist(&mut self, id: Id, ids: Vec<Id>) -> Effect {
        if matches!(self.modal, Some((_, modal::DUPLICATE))) {
            (self.modal, self.held_message) = (None, None);
        } else if self.playlist(&id).is_some_and(|p| p.song_count > 0)
            && self.playlist_ids(&id).is_none()
        {
            self.menu = None;
            let (step, pid) = (self.step(&id), id.clone());
            let load = |s: Session| async move { s.playlist(&pid).await };
            return self.call(load, "Could not add the songs.", move |a, page| {
                a.playlist(&id)?;
                let key = format!("playlist:{id}");
                if a.edits.playlists.contains_key(&key) {
                    if a.playlist_ids(&id).is_none() {
                        return a.change_rows(id, ids, Vec::new());
                    }
                } else if a.step(&id) == step {
                    a.replace_rows(key, Arc::new(page));
                }
                a.handle(Message::AddToPlaylist(id, ids))
            });
        }
        self.change_rows(id, ids, Vec::new())
    }

    pub(super) fn change_rows(&mut self, id: Id, add: Vec<Id>, rm: Vec<usize>) -> Effect {
        self.menu = None;
        let (key, undo) = self.snap(&id);
        let songs: Vec<Song> = self
            .find_songs(&add)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let (count, missing) = (add.len() as u32, songs.len() < add.len());
        let seconds = |songs: &[Song]| songs.iter().map(|s| s.duration).sum::<f32>();
        let duration = seconds(&songs);
        let (songs, unknown) = either(missing, (Vec::new(), (count, duration)), (songs, (0, 0.0)));
        let expected = (!rm.is_empty()).then(|| self.stale_ids(&key)).flatten();
        let mut total = None;
        self.edit::<PlaylistPage>(&key, |(p, rows)| {
            let absent = p.song_count.saturating_sub(rows.len() as u32);
            let absent_secs = (p.duration - seconds(rows)).max(0.0);
            let mut row = 0..;
            rows.retain(|_| row.next().is_some_and(|i| rm.binary_search(&i).is_err()));
            rows.extend(songs);
            p.song_count = rows.len() as u32 + absent + unknown.0;
            p.duration = seconds(rows) + absent_secs + unknown.1;
            total = Some((p.song_count, p.duration));
        });
        self.edit_playlist(&id, |p| {
            (p.song_count, p.duration) =
                total.unwrap_or((p.song_count + count, p.duration + duration));
        });
        self.edit::<Lists>("lists", |l| drop(l.remove(&id)));
        let verb = either(rm.is_empty(), "Added to", "Removed from");
        let note = format!("{verb} {}.", self.playlist(&id).map_or("", |p| &p.name));
        let pid = id.clone();
        let send =
            |s: Session| async move { s.playlist_update(&pid, None, None, None, &add, &rm).await };
        let sent = self.change_playlist(id, (key, undo), (missing, COVER_CHECKS), expected, send);
        batch![sent, self.toast(&note)]
    }

    pub(super) fn check_cover(&self, id: Id, old: Arc<str>, tries: u8) -> Effect {
        let step = self.step(&id);
        let run = reply(self.session.as_ref()?.guard(), move |a| {
            (a.step(&id) == step).then_some(())?;
            let check = move |a: &mut App, playlists: Vec<Playlist>| {
                let new = playlists
                    .iter()
                    .find(|p| a.step(&id) == step && p.id == id)?;
                let key = format!("playlist:{id}");
                a.edit::<PlaylistPage>(&key, |(p, _)| p.cover.clone_from(&new.cover));
                a.edit_playlist(&id, |p| p.clone_from(new));
                let same = new.cover.split('#').nth(1) == old.split('#').nth(1);
                (tries > 1 && same).then(|| a.check_cover(id, old, tries - 1))?
            };
            let load = |s: Session| async move { s.playlists().await };
            a.call(load, "Could not load the playlists.", check)
        });
        Some(later(COVER_WAIT, run))
    }
}
