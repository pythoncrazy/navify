use std::mem::replace;

use tokio::sync::oneshot;

use super::*;

const COVER_CHECKS: u8 = 3;
const COVER_WAIT: f32 = 2.0;

pub(super) type Lists = HashMap<Id, (String, Vec<Id>)>;
type Undo = Box<dyn FnOnce(&mut App) -> Effect + Send>;

pub(super) struct PlaylistEdit {
    result: oneshot::Receiver<Result<(), (usize, String)>>,
    pub(super) reload: bool,
    pub(super) cover_checks: u8,
    undo: Vec<Undo>,
}

#[derive(Default)]
pub struct PlaylistForm {
    pub name: String,
    pub description: Option<text_editor::Content>,
    pub public: bool,
}

impl App {
    pub fn playlist(&self, id: &str) -> Option<&Playlist> {
        let lib = self.data::<Lib>("lib");
        lib.and_then(|l| l.playlists.iter().find(|p| *p.id == *id))
            .or_else(|| Some(&self.data::<PlaylistPage>(&format!("playlist:{id}"))?.0))
    }

    pub(crate) fn playlist_ids(&self, id: &str) -> Option<impl Iterator<Item = &Id>> {
        let page = self.pages.get(&format!("playlist:{id}"));
        let songs = page.and_then(|page| page.downcast_ref::<PlaylistPage>());
        let (songs, ids) = match songs {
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

    fn edit_playlist(&mut self, id: &str, edit: impl Fn(&mut Playlist)) {
        let same = |p: &&mut Playlist| *p.id == *id;
        let edit = |l: &mut Lib| l.playlists.iter_mut().filter(same).for_each(edit);
        self.edit("lib", edit);
    }

    fn undo_playlist(&self, id: &str) -> Undo {
        let key = format!("playlist:{id}");
        let page = self.pages.get(&key).cloned();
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
            if let Some(page) = page {
                a.replace_rows(key.clone(), page);
            }
            a.pages.mark_stale("lib");
            a.pages.mark_stale(&key);
            let shown = (a.route == key).then(|| a.request(&key, 0)).flatten();
            batch![a.request("lib", 0), shown]
        })
    }

    pub(super) fn create_playlist(&mut self, mut name: String, ids: Vec<Id>) -> Effect {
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
        let route = format!("playlist:{id}");
        let undo = self.undo_playlist(&id);
        self.edit::<Lib>("lib", |l| l.playlists.retain(|p| p.id != id));
        self.pages.cache.remove(&route);
        if self.pages.is_loading(&route) {
            self.pages.outdated.insert(route.clone());
        }
        let edit = self.edits.playlists.remove(&route);
        let edit = edit.map(|edit| (Some(edit.result), edit.undo));
        let (earlier, undos) = edit.unwrap_or_default();
        let leave = (self.route == route).then(|| self.nav("home".into()));
        self.history.remove(&route);
        let pid = id.clone();
        let delete = |s: Session| async move {
            let failed = match earlier {
                Some(earlier) => earlier.await.map_or(Some(0), |done| Some(done.err()?.0)),
                None => None,
            };
            anyhow::Ok((failed, s.playlist_delete(&pid).await))
        };
        let sent = self.write(delete, move |a, result| {
            let (failed, result) = result.ok()?;
            let Err(e) = result else {
                a.edit::<Lists>("lists", |lists| drop(lists.remove(&id)));
                return None;
            };
            let note = a.toast(&format!("Could not delete the playlist. {e}"));
            let (restored, steps) = (undo(a), undos.len());
            let undone = undos.into_iter().skip(failed.unwrap_or(steps)).rev();
            let undone: Vec<_> = undone.filter_map(|undo| undo(a)).collect();
            batch![restored, Task::batch(undone), note]
        });
        batch![leave.flatten(), sent]
    }

    pub(super) fn edit_info(&mut self, id: Id, name: String, text: String, public: bool) -> Effect {
        (self.menu, self.modal) = (None, None);
        let key = format!("playlist:{id}");
        let undo = self.undo_playlist(&id);
        let shown = (self.source.page == key).then(|| replace(&mut self.source.name, name.clone()));
        let page = key.clone();
        let undo: Undo = Box::new(move |a| {
            if let Some(old) = shown.filter(|_| a.source.page == page) {
                a.source.name = old;
            }
            undo(a)
        });
        let set = |p: &mut Playlist| {
            (p.name, p.comment, p.public) = (name.clone(), text.clone(), public);
        };
        self.edit_playlist(&id, set);
        self.edit::<PlaylistPage>(&key, |(p, _)| set(p));
        let pid = id.clone();
        let send = |s: Session| async move {
            let (name, text, public) = (Some(name.as_str()), Some(text.as_str()), Some(public));
            s.playlist_update(&pid, name, text, public, &[], &[]).await
        };
        self.change_playlist(id, undo, false, 0, send)
    }

    pub(crate) fn add_page(&mut self, route: String, id: Id) -> Effect {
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
        let id = self.route.strip_prefix("playlist:").map(Arc::from)?;
        if rows.is_empty() {
            return None;
        }
        rows.sort_unstable();
        self.selection.clear();
        self.change_rows(id, Vec::new(), rows)
    }

    fn change_playlist<F: Reply<()>>(
        &mut self,
        id: Id,
        undo: Undo,
        reload: bool,
        cover_checks: u8,
        send: impl FnOnce(Session) -> F,
    ) -> Effect {
        let key = format!("playlist:{id}");
        let old_cover = self.playlist(&id).map(|p| p.cover.clone());
        let loading = self.pages.is_loading(&key);
        if loading {
            self.pages.outdated.insert(key.clone());
        }
        let edit = self.edits.playlists.remove(&key);
        let edit = edit.map(|edit| (Some(edit.result), edit.reload, edit.cover_checks, edit.undo));
        let (earlier, again, checks, mut undos) = edit.unwrap_or_default();
        let step = undos.len();
        undos.push(undo);
        let (done, result) = oneshot::channel();
        let edit = PlaylistEdit {
            result,
            reload: reload || loading || again,
            cover_checks: cover_checks.max(checks),
            undo: undos,
        };
        self.edits.playlists.insert(key.clone(), edit);
        self.edits.playlist_steps += 1;
        let send = |s| {
            let send = send(s);
            async move {
                let change = async {
                    if let Some(earlier) = earlier {
                        let stopped = "An earlier playlist change stopped.".to_string();
                        earlier.await.map_err(|_| (0, stopped))??;
                    }
                    send.await.map_err(|e| (step, e.to_string()))
                };
                let _ = done.send(change.await);
                Ok(())
            }
        };
        self.write(send, move |a, _| {
            a.edits.playlist_steps += 1;
            let result = a.edits.playlists.get_mut(&key)?.result.try_recv().ok()?;
            let edit = a.edits.playlists.remove(&key).expect("the edit is pending");
            if let Err((step, e)) = result {
                let note = a.toast(&format!("Could not change the playlist. {e}"));
                assert!(step < edit.undo.len(), "an undo for each change");
                let undo = edit.undo.into_iter().skip(step).rev();
                return batch![Task::batch(undo.filter_map(|undo| undo(a))), note];
            }
            let page = edit.reload.then(|| a.refetch(&key));
            let native = a.session.as_ref().is_some_and(|s| s.server.native);
            let cover = (edit.cover_checks > 0 && native)
                .then(|| a.check_cover(id, old_cover.unwrap_or_default(), edit.cover_checks))
                .flatten();
            batch![page.flatten(), cover]
        })
    }

    pub(super) fn add_to_playlist(&mut self, id: Id, ids: Vec<Id>) -> Effect {
        if matches!(self.modal, Some((_, modal::DUPLICATE))) {
            (self.modal, self.held_message) = (None, None);
        } else if self.playlist(&id).is_some_and(|p| p.song_count > 0)
            && self.playlist_ids(&id).is_none()
        {
            self.menu = None;
            let pid = id.clone();
            let load = |s: Session| async move { s.playlist(&pid).await };
            let step = self.edits.playlist_steps;
            return self.call(load, "Could not add the songs.", move |a, page| {
                a.playlist(&id)?;
                let key = format!("playlist:{id}");
                if a.edits.playlists.contains_key(&key) {
                    if a.playlist_ids(&id).is_none() {
                        return a.change_rows(id, ids, Vec::new());
                    }
                } else if a.edits.playlist_steps == step {
                    a.replace_rows(key, Arc::new(page));
                }
                a.handle(Message::AddToPlaylist(id, ids))
            });
        }
        self.change_rows(id, ids, Vec::new())
    }

    pub(super) fn change_rows(&mut self, id: Id, add: Vec<Id>, rm: Vec<usize>) -> Effect {
        self.menu = None;
        let undo = self.undo_playlist(&id);
        let key = format!("playlist:{id}");
        let songs = self.find_songs(&add).into_iter().flatten();
        let songs: Vec<Song> = songs.cloned().collect();
        let (count, missing) = (add.len() as u32, songs.len() < add.len());
        let seconds = |songs: &[Song]| songs.iter().map(|s| s.duration).sum::<f32>();
        let duration = seconds(&songs);
        let (songs, unknown) = either(missing, (Vec::new(), (count, duration)), (songs, (0, 0.0)));
        let fresh = self.pages.cache.get(&key).is_some_and(CachedPage::is_fresh);
        let old = !fresh || self.pages.is_loading(&key);
        let page = self.data::<PlaylistPage>(&key);
        let page = page.filter(|_| old && !rm.is_empty());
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
            (p.song_count, p.duration) =
                total.unwrap_or((p.song_count + count, p.duration + duration));
        });
        self.edit::<Lists>("lists", |l| drop(l.remove(&id)));
        let verb = either(rm.is_empty(), "Added to", "Removed from");
        let name = self.playlist(&id).map_or("", |p| &p.name);
        let note = format!("{verb} {name}.");
        let pid = id.clone();
        let send = |s: Session| async move {
            if let Some(expected) = expected {
                let (_, songs) = s.playlist(&pid).await?;
                let same = songs.iter().map(|s| &s.id).eq(&expected);
                anyhow::ensure!(same, "The playlist changed on the server.");
            }
            s.playlist_update(&pid, None, None, None, &add, &rm).await
        };
        let sent = self.change_playlist(id, undo, missing, COVER_CHECKS, send);
        batch![sent, self.toast(&note)]
    }

    pub(super) fn check_cover(&self, id: Id, old: Arc<str>, tries: u8) -> Effect {
        let step = self.edits.playlist_steps;
        let run = reply(self.session.as_ref()?.guard(), move |a| {
            if a.edits.playlist_steps != step {
                return None;
            }
            let check = move |a: &mut App, playlists: Vec<Playlist>| {
                if a.edits.playlist_steps != step {
                    return None;
                }
                let key = format!("playlist:{id}");
                let new = playlists.iter().find(|p| p.id == id)?;
                a.edit::<PlaylistPage>(&key, |(p, _)| p.cover.clone_from(&new.cover));
                a.edit_playlist(&id, |p| p.clone_from(new));
                let same = new.cover.split('#').nth(1) == old.split('#').nth(1);
                (tries > 1 && same)
                    .then(|| a.check_cover(id, old, tries - 1))
                    .flatten()
            };
            let load = |s: Session| async move { s.playlists().await };
            a.call(load, "Could not load the playlists.", check)
        });
        Some(later(COVER_WAIT, run))
    }
}
