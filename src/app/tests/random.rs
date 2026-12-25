use std::collections::BTreeMap;

use iced::futures::stream::SelectAll;

use super::*;

const SEEDS: u64 = 12;
const STEPS: usize = 50;
const SONGS: usize = 8;
const ROUTES: &str = "home|liked|album:a0|album:a1|artist:r0|discography:r0:|songs|albums:name|\
    search|search:song|lyrics|settings|radio|genres|genre:Rock|folders|profile|artists";
const KEYS: &str = "Delete|C+A|C+K|C+F|C+L|C+Alt+F|C+S|C+R|C+N|Alt+Shift+B|ArrowUp|ArrowDown|\
    Shift+ArrowDown|Enter|Escape";

#[derive(Default)]
struct Library {
    playlists: BTreeMap<String, (String, Vec<String>)>,
    stars: [Vec<String>; 3],
    ratings: HashMap<String, u8>,
    queue: Vec<String>,
    changes: usize,
    fail_percent: u8,
    log: Vec<String>,
}

impl Library {
    fn item(&self, id: &str) -> Value {
        let kind = "ras".find(&id[..1]).expect("an item kind");
        let n: usize = id[1..].parse().expect("an item number");
        let mut item = json!({"id": id, "title": format!("Song {id}"), "name": format!("Item {id}"),
            "artist": "A", "artistId": "r0", "album": "B", "albumId": format!("a{}", n / 4),
            "duration": 100 + n, "track": n % 4 + 1, "songCount": 4, "albumCount": 2});
        if self.stars[kind].iter().any(|star| star == id) {
            item["starred"] = "2026-01-01T00:00:00Z".into();
        }
        item
    }

    fn items(&self, kind: &str, numbers: std::ops::Range<usize>) -> Value {
        numbers.map(|n| self.item(&format!("{kind}{n}"))).collect()
    }

    fn starred(&self, kind: usize) -> Value {
        self.stars[kind].iter().map(|id| self.item(id)).collect()
    }

    fn playlist(&self, id: &str) -> Value {
        let (name, songs) = &self.playlists[id];
        let entry: Value = songs.iter().map(|id| self.item(id)).collect();
        json!({"id": id, "name": name, "songCount": songs.len(), "entry": entry})
    }

    fn answer(&mut self, head: &str) -> (&'static str, String) {
        let path = head.split(' ').nth(1).unwrap_or("/");
        let url = reqwest::Url::parse(&format!("http://server{path}")).expect("a URL");
        let method = url.path().rsplit('/').next().expect("a method");
        let all = |key: &str| -> Vec<String> {
            let pairs = url.query_pairs().filter(|pair| pair.0 == key);
            pairs.map(|pair| pair.1.into_owned()).collect()
        };
        let one = |key: &str| all(key).into_iter().next().unwrap_or_default();
        let id = one("id") + &one("playlistId");
        let fails = fastrand::u8(..100) < self.fail_percent;
        let (added, removed) = (all("songIdToAdd"), all("songIndexToRemove"));
        let line = format!("{method} {id} {added:?} {removed:?} failed: {fails}");
        self.log.push(line);
        if fails {
            return ("500 Error", String::new());
        }
        let playlists: Value = self.playlists.keys().map(|id| self.playlist(id)).collect();
        if url.path().starts_with("/api/") {
            let rows = match (method, one("starred") == "true") {
                ("playlist", _) => playlists,
                ("song", true) => self.starred(SONG),
                ("album", true) => self.starred(ALBUM),
                ("artist", true) => self.starred(ARTIST),
                ("song", _) => self.items("s", 0..SONGS),
                ("album", _) => self.items("a", 0..2),
                _ => self.items("r", 0..1),
            };
            return ("200 OK", rows.to_string());
        }
        let missing = json!({"status": "failed", "error": {"code": 70, "message": "Not found"}});
        subsonic(match method {
            "getPlaylist" | "updatePlaylist" | "deletePlaylist"
                if !self.playlists.contains_key(&id) =>
            {
                missing
            }
            "getPlaylists" => json!({"playlists": {"playlist": playlists}}),
            "getPlaylist" => json!({"playlist": self.playlist(&id)}),
            "createPlaylist" => {
                self.changes += 1;
                let id = format!("new{}", self.changes);
                self.playlists
                    .insert(id.clone(), (one("name"), all("songId")));
                json!({"playlist": self.playlist(&id)})
            }
            "updatePlaylist" => {
                let (name, songs) = self.playlists.get_mut(&id).expect("a playlist");
                name.clone_from(all("name").first().unwrap_or(&name.clone()));
                for row in removed.iter().rev() {
                    songs.remove(row.parse().expect("a row"));
                }
                songs.extend(added);
                json!({})
            }
            "deletePlaylist" => {
                self.playlists.remove(&id);
                json!({})
            }
            "star" | "unstar" => {
                for (stars, key) in self.stars.iter_mut().zip(["artistId", "albumId", "id"]) {
                    let ids = all(key);
                    stars.retain(|star| !ids.contains(star));
                    stars.extend(ids.into_iter().filter(|_| method == "star"));
                }
                json!({})
            }
            "setRating" => {
                self.ratings
                    .insert(id, one("rating").parse().expect("a rating"));
                json!({})
            }
            "savePlayQueue" => {
                self.queue = all("id");
                json!({})
            }
            "getStarred2" => json!({"starred2": {"artist": self.starred(ARTIST),
                "album": self.starred(ALBUM), "song": self.starred(SONG)}}),
            "getAlbum" => {
                let first = 4 * id[1..].parse::<usize>().expect("an album number");
                let songs = self.items("s", first..first + 4);
                json!({"album": with(self.item(&id), |album| album["song"] = songs)})
            }
            "getArtist" => {
                let albums = self.items("a", 0..2);
                json!({"artist": with(self.item(&id), |artist| artist["album"] = albums)})
            }
            "getTopSongs" => json!({"topSongs": {"song": self.items("s", 0..7)}}),
            "getAlbumList2" => json!({"albumList2": {"album": self.items("a", 0..2)}}),
            "search3" => json!({"searchResult3": {"artist": self.items("r", 0..1),
                "album": self.items("a", 0..2), "song": self.items("s", 0..SONGS)}}),
            "getArtists" => json!({"artists": {"index": [{"artist": self.items("r", 0..1)}]}}),
            "getScanStatus" => json!({"scanStatus": {"lastScan": "2026-01-01T00:00:00Z"}}),
            _ => json!({}),
        })
    }
}

fn random_action(a: &App) -> Vec<Message> {
    let any = |list: &str| -> String {
        let items: Vec<_> = list.split('|').collect();
        fastrand::choice(items).expect("an item").into()
    };
    let song = || Arc::<str>::from(format!("s{}", fastrand::usize(..SONGS)));
    let playlists = a.data::<Lib>("lib").map_or(&[][..], |lib| &lib.playlists);
    let playlist = fastrand::choice(playlists).map(|p| p.id.clone());
    let own_route = playlist.clone().filter(|_| fastrand::bool());
    let route = own_route.map_or_else(|| any(ROUTES), |id| format!("playlist:{id}"));
    let (n, on) = (fastrand::usize(..9), fastrand::bool());
    let message = match (fastrand::u8(..20), playlist) {
        (0..=7, _) => {
            let (width, height) = a.view_size();
            let at = iced::Point::new(fastrand::f32() * width, fastrand::f32() * height);
            CURSOR.store(bits(at.x, at.y), Relaxed);
            let mut ui = window_ui(a);
            click_at(&mut ui, at);
            return ui.into_messages().collect();
        }
        (8 | 9, _) => Message::Nav(route),
        (10, _) => Message::RowMenu(route, n),
        (11, _) => Message::PlayPage(route, fastrand::u8(..4)),
        (12, _) => Message::Key(any(KEYS), false),
        (13, _) => either(on, Message::Back, Message::RemoveFromQueue(n)),
        (14, _) => {
            let (text, field) = (any("s|song s1||none"), fastrand::usize(..3));
            task(move |a| a.type_search(text.clone(), field, on))
        }
        (15, _) => {
            let (id, stars) = (song(), fastrand::u8(..6));
            let known = a.find_songs(std::slice::from_ref(&id))[0].is_some();
            match on && known {
                true => Message::Star(SONG, vec![id], fastrand::bool()),
                false => task(move |a| a.set_rating(id.clone(), stars)),
            }
        }
        (16, Some(id)) => Message::EditPlaylist(id, any("Q|B|Z"), String::new(), on),
        (17, Some(id)) if fastrand::u8(..4) == 0 => task(move |a| a.delete_playlist(id.clone())),
        (18, Some(id)) => {
            let (key, ids) = (format!("playlist:{id}"), vec![song()]);
            task(move |a| {
                let load = a.refetch(&key);
                batch![load, a.change_rows(id.clone(), ids.clone(), Vec::new())]
            })
        }
        (_, Some(id)) => Message::AddToPlaylist(id, vec![song(), song()]),
        _ => Message::CreatePlaylist(any("|New"), vec![song()]),
    };
    vec![message]
}

async fn random_session(seed: u64) {
    fastrand::seed(seed);
    let library = Arc::new(Mutex::new(Library {
        playlists: BTreeMap::from([
            (
                "p1".into(),
                ("One".into(), ["s0", "s1", "s0"].map(String::from).into()),
            ),
            ("p2".into(), ("Two".into(), vec!["s5".into()])),
        ]),
        stars: [vec![], vec![], vec!["s1".into(), "s2".into()]],
        fail_percent: [0, 15, 15][seed as usize % 3],
        ..Default::default()
    }));
    let server = library.clone();
    let url = serve(move |head| {
        std::thread::sleep(Duration::from_millis(fastrand::u64(..6)));
        let reply = server.lock().expect("the library").answer(head);
        std::thread::sleep(Duration::from_millis(fastrand::u64(..4).pow(3)));
        reply
    });
    let mut a = server_app(url, seed % 4 > 1);
    a.cfg.settings.banners = false;
    let start = a.open_session().expect("the start requests");
    let mut actions = SelectAll::from_iter(into_stream(start));
    for step in 0..=STEPS {
        let last = step == STEPS;
        if last {
            library.lock().expect("the library").fail_percent = 0;
            actions.extend(a.save_queue().and_then(into_stream));
        }
        for message in either(last, Vec::new(), random_action(&a)) {
            if !matches!(message, Message::LogOut) {
                actions.extend(into_stream(a.update(message)));
            }
        }
        loop {
            let busy = !a.pages.pending.is_empty() || a.edits.writes > 0 || a.saving.dirty;
            let wait = either(last && busy, 20_000, fastrand::u64(..4));
            let action = tokio::time::timeout(Duration::from_millis(wait), actions.next()).await;
            match action {
                Ok(Some(Action::Output(m))) => actions.extend(into_stream(a.update(m))),
                Ok(Some(_)) => {}
                _ => break assert!(!last || !busy, "seed {seed}: {:?}", a.pages.pending),
            }
        }
    }
    let library = library.lock().expect("the library");
    let log = format!("seed {seed}\n{}", library.log.join("\n"));
    assert!(a.queue.iter().map(|s| &*s.id).eq(&library.queue), "{log}");
    let key = a.key_of(&a.route);
    assert!(a.page(&key).is_some(), "{key} did not load. {log}");
    assert!(
        a.pages.outdated.is_empty() && a.pages.asked.is_empty(),
        "{log}"
    );
    assert!(
        a.edits.playlists.is_empty() && a.edits.items.is_empty(),
        "{log}"
    );
    let Some(lib) = a.data::<Lib>("lib") else {
        return;
    };
    let shown = lib
        .playlists
        .iter()
        .map(|p| (&*p.id, (&*p.name, p.song_count as usize)));
    let saved = library
        .playlists
        .iter()
        .map(|(id, p)| (&**id, (&*p.0, p.1.len())));
    let (shown, saved) = (BTreeMap::from_iter(shown), BTreeMap::from_iter(saved));
    assert_eq!(shown, saved, "{log}");
    let shown: HashSet<_> = lib.songs.iter().map(|s| s.id.to_string()).collect();
    assert_eq!(
        shown,
        library.stars[SONG].iter().cloned().collect(),
        "{log}"
    );
    for (id, (_, songs)) in &library.playlists {
        let page = a.pages.cache.get(&format!("playlist:{id}"));
        let page = page.filter(|page| page.is_fresh());
        if let Some((_, rows)) = page.and_then(|p| p.page.downcast_ref::<PlaylistPage>()) {
            assert!(
                rows.iter().map(|s| &*s.id).eq(songs),
                "playlist {id}. {log}"
            );
        }
    }
    for (id, rating) in &a.edits.ratings {
        let saved = library.ratings.get(&**id).copied().unwrap_or_default();
        assert_eq!(saved, *rating, "rating of {id}. {log}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_actions_keep_the_app_and_the_server_equal() {
    let _input = INPUT.lock().await;
    let seeds = std::env::var("NAVIFY_TEST_SEEDS").ok();
    let seeds = seeds.and_then(|seeds| {
        let (first, last) = seeds.split_once('-')?;
        Some(first.parse().ok()?..last.parse().ok()?)
    });
    for seed in seeds.unwrap_or(0..SEEDS) {
        random_session(seed).await;
    }
}
