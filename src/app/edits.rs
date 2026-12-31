use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::watch;

use super::*;

pub(super) const RATINGS: usize = 3;

type ItemKey = (usize, Id);
pub(super) type ItemEdit = (usize, Option<u8>, watch::Receiver<()>);

#[derive(Default)]
pub(crate) struct Edits {
    pub(super) stars: [HashMap<Id, bool>; 3],
    star_order: [Vec<Id>; 3],
    pub(crate) ratings: HashMap<Id, u8>,
    pub(super) rating_seq: u64,
    pub(crate) plays: HashMap<Id, u32>,
    pub(super) writes: usize,
    pub(super) items: HashMap<ItemKey, ItemEdit>,
    pub(super) playlists: HashMap<String, PlaylistEdit>,
    pub(super) playlist_steps: HashMap<Id, usize>,
}

fn star_rows<T>(
    rows: &mut Vec<T>,
    items: &mut Vec<T>,
    order: &mut Vec<Id>,
    new: usize,
    ids: &[Id],
    on: bool,
    id: fn(&T) -> &Id,
) {
    if order.is_empty() {
        order.extend(rows.iter().map(id).cloned());
    }
    let selected: HashSet<&Id> = ids.iter().collect();
    if !on {
        items.extend(rows.extract_if(.., |row| selected.contains(id(row))));
        return;
    }
    let present: HashSet<&Id> = rows.iter().map(id).collect();
    items.retain(|item| selected.contains(id(item)) && !present.contains(id(item)));
    let at = new.min(rows.len());
    rows.splice(at..at, items.drain(..));
    let rank: HashMap<&Id, usize> = order.iter().zip(1..).collect();
    rows.sort_by_key(|row| rank.get(id(row)).copied().unwrap_or(new));
}

fn utc_now() -> Arc<str> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.unwrap_or_default().as_secs();
    let (days, hour, minute, second) = (now / 86400, now / 3600 % 24, now / 60 % 60, now % 60);
    let (era, day) = ((days + 719_468) / 146_097, (days + 719_468) % 146_097);
    let year = (day - day / 1460 + day / 36524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let year = era * 400 + year + month / 10;
    let month = (month + 2) % 12 + 1;
    format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z").into()
}

fn star_copies<'a, T: Clone + 'a>(
    found: impl Iterator<Item = Option<&'a T>>,
    copies: &mut Vec<T>,
    on: bool,
    starred: fn(&mut T) -> &mut bool,
) -> Vec<Option<bool>> {
    let flag = |item: Option<&T>| {
        let mut item = item?.clone();
        let was = replace(starred(&mut item), true);
        copies.extend(on.then_some(item));
        Some(was)
    };
    found.map(flag).collect()
}

impl App {
    pub(crate) fn star_state(&self, kind: usize, id: &str) -> Option<bool> {
        let like = || Some(self.catalog.as_ref()?.likes.as_ref()?[kind].contains(id));
        self.edits.stars[kind].get(id).copied().or_else(like)
    }

    pub(crate) fn set_starred(&mut self, kind: usize, mut ids: Vec<Id>, on: bool) -> Effect {
        self.menu = None;
        let mut seen = HashSet::new();
        ids.retain(|id| seen.insert(id.clone()));
        let mut items = Trio::default();
        let flags = match kind {
            ARTIST => {
                let found = ids.iter().map(|id| self.find_artist(id));
                star_copies(found, &mut items.0, on, |a| &mut a.starred)
            }
            ALBUM => {
                let found = ids.iter().map(|id| self.find_album(id));
                star_copies(found, &mut items.1, on, |a| &mut a.starred)
            }
            _ => star_copies(self.find_songs(&ids).into_iter(), &mut items.2, on, |s| {
                &mut s.starred
            }),
        };
        items.2.reverse();
        let now = utc_now();
        for song in &mut items.2 {
            song.starred_at = now.clone();
        }
        let liked = self.data::<Lib>("lib").map(|lib| lib.ids(kind));
        let was = |id, flag| match &liked {
            Some(liked) => liked.contains(id),
            None => self.star_state(kind, id).or(flag).unwrap_or(!on),
        };
        let edited = ids.iter().zip(flags);
        let edited = edited.map(|(id, flag)| ((kind, id.clone()), Some(was(id, flag).into())));
        let edited = edited.collect();
        let group = self.edits.items.keys().any(|(k, _)| *k == kind);
        let liked = liked.unwrap_or_default();
        let kept = |id: &Id| group && (!on || !seen.contains(id) || liked.contains(id));
        self.edits.star_order[kind].retain(kept);
        self.star(kind, &ids, on, &mut items);
        let mut kinds: [Vec<Id>; 3] = Default::default();
        kinds[kind] = ids;
        let send = |s: Session| async move { s.star(&kinds, on).await };
        let fail = "Could not update Your Library.";
        self.change_items(edited, on.into(), send, fail, move |a, back| {
            let ids: Vec<_> = back.into_iter().map(|((_, id), _)| id).collect();
            a.star(kind, &ids, !on, &mut items);
        })
    }

    fn star(&mut self, kind: usize, ids: &[Id], on: bool, items: &mut Trio) {
        if ids.is_empty() {
            return;
        }
        if self.route == "liked" && kind == SONG {
            self.selection.clear();
            self.hover.take_if(|h| h.starts_with("liked#"));
        }
        self.edits.stars[kind].extend(ids.iter().map(|id| (id.clone(), on)));
        let mut old = take(&mut self.edits.star_order[kind]);
        let (order, end) = (&mut old, usize::MAX);
        self.edit::<Lib>("lib", |l| {
            l.seen.clear();
            match kind {
                ARTIST => star_rows(&mut l.artists, &mut items.0, order, end, ids, on, |a| &a.id),
                ALBUM => star_rows(&mut l.albums, &mut items.1, order, end, ids, on, |a| &a.id),
                _ => {
                    l.duration.take();
                    let songs = Arc::make_mut(&mut l.songs);
                    star_rows(songs, &mut items.2, order, 0, ids, on, |s| &s.id)
                }
            }
        });
        self.edits.star_order[kind] = old;
    }

    pub(crate) fn rating_of(&self, song: &Song) -> u8 {
        let idx = || self.catalog.as_ref()?.song(&song.id).map(|s| s.user_rating);
        let r = self.edits.ratings.get(&song.id).copied();
        r.or_else(idx).unwrap_or(song.user_rating)
    }

    pub(crate) fn plays_of(&self, song: &Song) -> u32 {
        let idx = || Some(self.catalog.as_ref()?.song(&song.id)?.play_count);
        let edited = self.edits.plays.get(&song.id).copied();
        song.play_count.max(edited.or_else(idx).unwrap_or(0))
    }

    pub(crate) fn set_rating(&mut self, (id, rating): (Id, u8)) -> Effect {
        self.edits.rating_seq += 1;
        let old = self.edits.ratings.insert(id.clone(), rating);
        self.edit::<Lib>("lib", |l| l.seen.clear());
        self.menu = None;
        let edited = vec![((RATINGS, id.clone()), old)];
        let send = |s: Session| async move { s.rate(&id, rating).await };
        let fail = "Could not set the rating.";
        self.change_items(edited, rating, send, fail, |a, back| {
            for ((_, id), old) in back {
                match old {
                    Some(old) => a.edits.ratings.insert(id, old),
                    None => a.edits.ratings.remove(&id),
                };
            }
        })
    }

    pub(super) fn write<T: Send + 'static, F: Reply<T>>(
        &mut self,
        send: impl FnOnce(Session) -> F,
        done: impl FnOnce(&mut App, anyhow::Result<T>) -> Effect + Send + 'static,
    ) -> Effect {
        self.session.as_ref()?;
        self.edits.writes += 1;
        if self.pages.is_loading("lib") {
            self.pages.outdated.insert("lib".into());
        }
        self.ask(send, move |a, result| {
            a.edits.writes -= 1;
            let done = done(a, result);
            if a.edits.writes > 0 || a.pages.is_loading("lib") || !a.pages.outdated.remove("lib") {
                return done;
            }
            batch![done, a.refetch("lib")]
        })
    }

    fn change_items<F: Reply<()>>(
        &mut self,
        items: Vec<(ItemKey, Option<u8>)>,
        to: u8,
        send: impl FnOnce(Session) -> F,
        fail: &'static str,
        undo: impl FnOnce(&mut App, Vec<(ItemKey, Option<u8>)>) + Send + 'static,
    ) -> Effect {
        let (done, last) = watch::channel(());
        let mut earlier = Vec::new();
        for (key, was) in &items {
            let entry = self.edits.items.entry(key.clone());
            let edit = entry.or_insert_with(|| (0, *was, last.clone()));
            if edit.0 > 0 {
                earlier.push(replace(&mut edit.2, last.clone()));
            }
            edit.0 += 1;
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
                let edit = a.edits.items.get_mut(&key).expect("a pending item");
                edit.0 -= 1;
                edit.1 = either(result.is_ok(), Some(to), edit.1);
                if edit.0 == 0 {
                    let (_, saved, _) = a.edits.items.remove(&key).expect("a pending item");
                    back.extend((saved != Some(to)).then_some((key, saved)));
                }
            }
            let error = result.err()?;
            undo(a, back);
            Some(a.toast(&format!("{fail} {error}")))
        })
    }
}
