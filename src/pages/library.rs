use super::*;
use iced::widget::tooltip::Position::Top;

pub fn plain(html: &str) -> String {
    let mut parts = html.split('<');
    let start = parts.next().unwrap_or_default();
    let texts = parts.filter_map(|p| Some(p.split_once('>')?.1));
    let text: String = std::iter::once(start).chain(texts).collect();
    text.trim().to_string()
}

pub fn public(app: &App) -> impl Iterator<Item = &Playlist> {
    playlists(app).iter().filter(|p| p.public && app.owns(p))
}

pub(super) fn profile(app: &App) -> Option<(El<'_>, Option<El<'_>>)> {
    let (artists, songs) = app.data::<(Vec<Artist>, Vec<Song>)>("profile")?;
    let head = |title, all| down![4; heading(app, title, all), note("Only visible to you", 14.0, [0.0, PAD])];
    let count = app.grid().0;
    let cards = artists.iter().take(count).map(|a| artist_card(app, a));
    let top_artists =
        down![8; head("Top artists", None), Row::with_children(cards).padding([0, 12])];
    let rows = song_rows(app, songs, columns(app, true, false, songs, 0)).padding([0.0, PAD]);
    let top_tracks = down![17; head("Top tracks", Some("songs:frequent".into())), rows];
    let cards = public(app).take(count).map(|p| playlist_card(app, p));
    let body = down![40;
        (!artists.is_empty()).then_some(top_artists), (!songs.is_empty()).then_some(top_tracks),
        shelf(app, "Public Playlists", None, cards)
    ];
    let user = user(app);
    let color = theme::hue(user.chars().next().map_or('?', |c| c.to_ascii_uppercase()) as usize);
    let count = plural(public(app).count() as u32, "Public Playlist");
    let settings = tool_btn(icon(icon::SETTINGS, 28.0), Message::Nav("settings".into()));
    let art = avatar(user, art_px(app)).into();
    let meta = sub(count, 14.0).color(TEXT).into();
    let tools = vec![tip(settings, "Go to settings", Top)];
    let head = (art, "Profile", user, meta);
    let body = body.padding(padding::top(17).bottom(PAD * 2.0)).into();
    Some(super::page(app, head, (color, tools, false), body, None))
}

fn album_grid(app: &App) -> Option<El<'_>> {
    let albums = app.listed(&app.route, |(_, a, _): &Trio| a)?;
    Some(grid(app, albums.len(), None, |n| {
        album_card(app, albums.at(n), &*albums.at(n).artist)
    }))
}

pub(super) const ALBUM_SORTS: [(&str, &str); 7] = pairs! {
    "newest" => "Recently added", "recent" => "Recently played", "frequent" => "Most played",
    "name" => "Name", "artist" => "Artist", "year" => "Year", "random" => "Random"
};

pub(super) fn library<'a>(app: &'a App, kind: &str, sort: &str) -> El<'a> {
    let (head, cards) = if kind == "artists" {
        let artists = app.listed(&app.route, |(artists, _, _): &Trio| artists);
        let cards = artists.map(|a| grid(app, a.len(), None, |n| artist_card(app, a.at(n))));
        (down![0; bold("Artists", 32.0)], cards)
    } else {
        let sort = either(sort.is_empty(), "newest", sort);
        let chip = |(id, label)| theme::chip_btn(label, sort == id, go("albums", id));
        let chips = theme::chips(ALBUM_SORTS.map(chip));
        (down![16; bold("Albums", 32.0), chips], album_grid(app))
    };
    let head = head.padding(Padding::new(PAD).top(HEADER_TOP).bottom(0));
    down![0; head.height(grid_y(app)), cards].into()
}

pub(super) fn genre<'a>(app: &'a App, name: &'a str) -> El<'a> {
    let genres = app.data::<Vec<Genre>>("genres");
    let place = genres.and_then(|genres| genres.iter().position(|g| g.name == name));
    let color = theme::hue(place.unwrap_or_else(|| name.bytes().map(usize::from).sum()));
    let title = container(huge(name, app.main_w() - 2.0 * PAD, f32::INFINITY)).padding(PAD);
    let title = title.width(Fill).align_bottom(grid_y(app) - PAD - 40.0);
    let stops = [(0.0, color), (1.0, theme::deep(color))];
    let head = container(heading(app, "Albums", None)).height(32);
    let body = down![8; head, album_grid(app)].padding(padding::top(PAD));
    down![0; back(&stops, None, title), fade(theme::dim(color), 232.0, body.width(Fill))].into()
}

pub(super) fn folders(app: &App) -> El<'_> {
    let (width, row_height) = (app.main_w() - 2.0 * PAD, app.row_h());
    let line = |glyph: char, name, url, open: Message, warm: String| -> El<'_> {
        let is_current = |s: &Song| !str::is_empty(url) && *s.url == *url;
        let glyph = container(icon(glyph, 20.0).color(SUB).center()).center(row_height - 16.0);
        let glyph = glyph.style(fill(ELEVATED, 4.0)).into();
        let color = either(app.current_song().is_some_and(is_current), ACCENT, TEXT);
        let content = media(glyph, name, url, width - 80.0, color);
        let line = press(content, [8, 16], theme::track(), open)
            .width(Fill)
            .height(row_height);
        wrap(line, Mode::Warm(warm))
    };
    let folder_line = |name, id: &str| {
        let route = if id.is_empty() {
            String::new()
        } else {
            format!("folder:{id}")
        };
        let fresh = app.pages.cache.get(&route).is_some_and(|c| c.is_fresh());
        let warm = either(
            route.is_empty() || fresh || app.pages.is_loading(&route),
            String::new(),
            route.clone(),
        );
        let open = either(route.is_empty(), Message::Noop, Message::Nav(route));
        line(icon::FOLDER, name, "", open, warm)
    };
    let key = app.route.as_str();
    let artists = app.data::<Vec<Artist>>(key).map_or(&[][..], |a| a);
    let stations = app.data::<Vec<Song>>(key);
    let stations = stations.map(|songs| ("Radio stations", &songs[..]));
    let folder = app.data::<(String, Vec<Song>)>(key);
    let folder = folder.map(|(name, songs)| (&**name, &songs[..]));
    let (name, songs) = folder.or(stations).unwrap_or(("Folders", &[]));
    let meta = (!songs.is_empty())
        .then(|| app.track_meta(key, songs))
        .flatten();
    let dirs = meta.as_deref().map_or(&[][..], |m| &m.dirs);
    let has_tracks = !songs.is_empty() && key.starts_with("folder:") && dirs.len() < songs.len();
    let cols = has_tracks.then(|| columns(app, false, false, songs, 0));
    let count = artists.len() + songs.len();
    let list = long_list(
        app.list_window(DIR_Y),
        row_height,
        count,
        3,
        has_tracks,
        |n| {
            let Some(n) = n.checked_sub(artists.len()) else {
                let artist = &artists[n];
                return folder_line(&artist.name, &artist.id);
            };
            let song = &songs[n];
            if song.is_dir {
                return folder_line(&song.title, &song.id);
            }
            if let Some(cols) = cols
                && song.url.is_empty()
            {
                let shown = n + 1 - dirs.partition_point(|&i| (i as usize) < n);
                return track(app, song, (n, shown), key, cols);
            }
            let play = Message::Play(vec![song.clone()], 0, song.title.to_string(), 0.0);
            line(icon::RADIO, &song.title, &song.url, play, String::new())
        },
    );
    let title = container(ell(name, width, 32.0, Bold)).padding(Padding::new(PAD).top(HEADER_TOP));
    let none =
        (count == 0 && key == "radio").then(|| sub("The server has no radio stations.", 16.0));
    down![0; title.width(Fill).height(DIR_Y), container(down![0; list, none]).padding(Padding::new(PAD).top(0))].into()
}
