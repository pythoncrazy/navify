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
        key == self.route
            && self.owns_playlist(key)
            && self.playlist_sort == 0
            && self
                .search
                .page
                .as_deref()
                .is_none_or(|q| q.trim().is_empty())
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
        let rows: Vec<usize> = match in_multi {
            true => self.selection.rows.to_vec(),
            false => vec![row],
        };
        let ids: Vec<Id> = rows
            .iter()
            .filter_map(|&r| songs.get(r))
            .filter(|s| !s.is_dir && s.url.is_empty())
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
        if !DOWN.load(Relaxed) {
            return;
        }
        if let Some(drag) = &mut self.track_drag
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
        if let Some(id) = self
            .hover
            .as_deref()
            .and_then(|h| h.strip_prefix("lib:playlist:"))
            && self.owns_playlist(&format!("playlist:{id}"))
        {
            let id: Id = id.into();
            return self.handle(Message::AddToPlaylist(id, drag.ids));
        }
        if self.can_reorder_playlist(&drag.key)
            && let Some(target) = self
                .hover
                .as_deref()
                .and_then(|h| h.strip_prefix(&drag.key))
                .and_then(|rest| rest.strip_prefix('#'))
                .and_then(|n| n.parse::<usize>().ok())
            && !drag.rows.contains(&target)
        {
            let id: Id = drag.key.strip_prefix("playlist:")?.into();
            return self.reorder_playlist(id, drag.rows, target, target > drag.row);
        }
        None
    }

    fn reorder_playlist(&mut self, id: Id, rows: Vec<usize>, target: usize, after: bool) -> Effect {
        let (key, undo) = self.snap(&id);
        let (p, songs) = self.data::<PlaylistPage>(&key)?;
        let len = songs.len();
        let complete = len > 1 && (p.song_count == 0 || p.song_count as usize == len);
        let valid = complete
            && !rows.is_empty()
            && rows.iter().all(|&r| r < len)
            && target < len
            && !rows.contains(&target);
        valid.then_some(())?;
        let before = rows.partition_point(|&r| r < target);
        let insert_at = target - before + usize::from(after);
        let contiguous = rows[rows.len() - 1] - rows[0] + 1 == rows.len();
        if contiguous && insert_at == rows[0] {
            return None;
        }
        let fresh = self.pages.cache.get(&key).is_some_and(CachedPage::is_fresh);
        let old = !fresh || self.pages.is_loading(&key);
        let expected: Option<Vec<Id>> = old.then(|| songs.iter().map(|s| s.id.clone()).collect());
        let anchor_pos = self
            .selection
            .at
            .as_ref()
            .and_then(|(_, r)| rows.iter().position(|x| x == r))
            .unwrap_or(0);
        self.edit::<PlaylistPage>(&key, |(_, list)| {
            let mut i = 0;
            let moved: Vec<Song> = list
                .extract_if(.., |_| {
                    let picked = rows.binary_search(&i).is_ok();
                    i += 1;
                    picked
                })
                .collect();
            list.splice(insert_at..insert_at, moved);
        });
        if self.selection.is_in(&key) {
            let next: Vec<usize> = (insert_at..insert_at + rows.len()).collect();
            let anchor = insert_at + anchor_pos;
            self.move_picked(
                key.clone(),
                select::RowSet::from_vec(next),
                [Some(anchor), Some(anchor), None],
            );
        }
        let new_ids: Vec<Id> = self
            .data::<PlaylistPage>(&key)?
            .1
            .iter()
            .map(|s| s.id.clone())
            .collect();
        let pid = id.clone();
        let send = |s: Session| async move {
            if let Some(expected) = expected {
                let (_, songs) = s.playlist(&pid).await?;
                let same = songs.iter().map(|s| &s.id).eq(&expected);
                anyhow::ensure!(same, "The playlist changed on the server.");
            }
            s.playlist_reorder(&pid, &new_ids).await
        };
        self.change_playlist(id, key, undo, false, COVER_CHECKS, send)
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
        self.change_playlist(id, key, undo, false, 0, send)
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

    pub(super) fn remove_rows(&mut self, mut rows: Vec<usize>) -> Effect {
        (!rows.is_empty()).then_some(())?;
        let id = self.route.strip_prefix("playlist:").map(Arc::from)?;
        rows.sort_unstable();
        self.selection.clear();
        self.change_rows(id, Vec::new(), rows)
    }

    fn change_playlist<F: Reply<()>>(
        &mut self,
        id: Id,
        key: String,
        undo: Snap,
        reload: bool,
        cover_checks: u8,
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
        let send = |s| {
            let send = send(s);
            async move {
                let change = async {
                    if let Some(rx) = earlier {
                        let stopped = String::from("An earlier playlist change stopped.");
                        rx.await.map_err(|_| (0, stopped))??;
                    }
                    send.await.map_err(|e| (step, e.to_string()))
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

    pub(super) fn add_to_playlist(&mut self, id: Id, ids: Vec<Id>) -> Effect {
        if matches!(self.modal, Some((_, modal::DUPLICATE))) {
            (self.modal, self.held_message) = (None, None);
        } else if self.playlist(&id).is_some_and(|p| p.song_count > 0)
            && self.playlist_ids(&id).is_none()
        {
            self.menu = None;
            let step = self.edits.playlist_steps.get(&id).copied().unwrap_or(0);
            let pid = id.clone();
            let load = |s: Session| async move { s.playlist(&pid).await };
            return self.call(load, "Could not add the songs.", move |a, page| {
                a.playlist(&id)?;
                let key = format!("playlist:{id}");
                if a.edits.playlists.contains_key(&key) {
                    if a.playlist_ids(&id).is_none() {
                        return a.change_rows(id, ids, Vec::new());
                    }
                } else if a.edits.playlist_steps.get(&id).copied().unwrap_or(0) == step {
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
        let songs = self.find_songs(&add).into_iter().flatten();
        let songs: Vec<Song> = songs.cloned().collect();
        let (count, missing) = (add.len() as u32, songs.len() < add.len());
        let seconds = |songs: &[Song]| songs.iter().map(|s| s.duration).sum::<f32>();
        let duration = seconds(&songs);
        let (songs, unknown) = either(missing, (Vec::new(), (count, duration)), (songs, (0, 0.0)));
        let fresh = self.pages.cache.get(&key).is_some_and(CachedPage::is_fresh);
        let old = (!fresh || self.pages.is_loading(&key)) && !rm.is_empty();
        let page = self.data::<PlaylistPage>(&key).filter(|_| old);
        let expected: Option<Vec<Id>> = page.map(|p| p.1.iter().map(|s| s.id.clone()).collect());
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
            let next = total.unwrap_or((p.song_count + count, p.duration + duration));
            (p.song_count, p.duration) = next;
        });
        self.edit::<Lists>("lists", |l| drop(l.remove(&id)));
        let verb = either(rm.is_empty(), "Added to", "Removed from");
        let note = format!("{verb} {}.", self.playlist(&id).map_or("", |p| &p.name));
        let pid = id.clone();
        let send = |s: Session| async move {
            if let Some(expected) = expected {
                let (_, songs) = s.playlist(&pid).await?;
                let same = songs.iter().map(|s| &s.id).eq(&expected);
                anyhow::ensure!(same, "The playlist changed on the server.");
            }
            s.playlist_update(&pid, None, None, None, &add, &rm).await
        };
        let sent = self.change_playlist(id, key, undo, missing, COVER_CHECKS, send);
        batch![sent, self.toast(&note)]
    }

    pub(super) fn check_cover(&self, id: Id, old: Arc<str>, tries: u8) -> Effect {
        let step = self.edits.playlist_steps.get(&id).copied().unwrap_or(0);
        let run = reply(self.session.as_ref()?.guard(), move |a| {
            (a.edits.playlist_steps.get(&id).copied().unwrap_or(0) == step).then_some(())?;
            let check = move |a: &mut App, playlists: Vec<Playlist>| {
                let same_step = a.edits.playlist_steps.get(&id).copied().unwrap_or(0) == step;
                let new = playlists.iter().find(|p| same_step && p.id == id)?;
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
