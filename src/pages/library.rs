use iced::widget::tooltip::Position::Top;

use iced::widget::column;

use super::*;

pub fn plain(html: &str) -> String {
    let mut parts = html.split('<');
    let start = parts.next().unwrap_or_default();
    let texts = parts.filter_map(|part| part.split_once('>'));
    let texts = texts.map(|(_, text)| text);
    let text: String = std::iter::once(start).chain(texts).collect();
    text.trim().to_string()
}

pub fn public(app: &App) -> impl Iterator<Item = &Playlist> {
    playlists(app).iter().filter(|p| p.public && app.owns(p))
}

pub(super) fn profile(app: &App) -> Option<El<'_>> {
    let (artists, songs) = app.data::<(Vec<Artist>, Vec<Song>)>("profile")?;
    let head = |title, all| {
        let hint = container(sub("Only visible to you", 14.0));
        column![heading(title, all), hint.padding([0.0, PAD])].spacing(4)
    };
    let count = app.grid().0;
    let cards = artists.iter().take(count).map(|a| artist_card(app, a));
    let cards = container(Row::with_children(cards)).padding([0, 12]);
    let top_artists = column![head("Top artists", None), cards].spacing(8);
    let columns = columns(app, true, false, songs.len());
    let rows = songs.iter().enumerate().map(|(n, song)| {
        let row = track(app, song, n, "profile", columns, false);
        container(row).padding([0.0, PAD]).into()
    });
    let all = Some("songs:frequent".into());
    let top_tracks = column![head("Top tracks", all), Column::with_children(rows)];
    let cards = public(app).take(count).map(|p| playlist_card(app, p));
    let body = column![
        (!artists.is_empty()).then_some(top_artists),
        (!songs.is_empty()).then_some(top_tracks.spacing(17)),
        shelf("Public Playlists", None, cards)
    ];
    let body = body.padding(padding::top(17).bottom(PAD * 2.0));
    let user = user(app);
    let count = plural(public(app).count() as u32, "Public Playlist");
    let settings = Message::Nav("settings".into());
    let settings = tool_btn(icon(icon::SETTINGS, 28.0), settings);
    let page = Page {
        art: avatar(user, art_px(app)).into(),
        kind: "Profile",
        title: user,
        meta: sub(count, 14.0).color(TEXT).into(),
        color: initial(user).1,
        tools: vec![tip(settings, "Go to settings", Top)],
    };
    Some(super::page(app, page, body.spacing(40).into()))
}

fn album_grid(app: &App) -> Option<El<'_>> {
    let albums = app.listed(&app.route, |(_, albums, _): &Trio| albums)?;
    Some(card_grid(app, albums.len(), |n| {
        let album = albums.at(n);
        album_card(app, album, album.artist.as_ref())
    }))
}

pub(super) fn library<'a>(app: &'a App, kind: &str, sort: &str) -> El<'a> {
    const SORTS: [(&str, &str); 7] = [
        ("newest", "Recently added"),
        ("recent", "Recently played"),
        ("frequent", "Most played"),
        ("name", "Name"),
        ("artist", "Artist"),
        ("year", "Year"),
        ("random", "Random"),
    ];
    let head = match kind {
        "artists" => column![bold("Artists", 32.0)],
        _ => {
            let sort = if sort.is_empty() { "newest" } else { sort };
            let chip = |(id, label)| theme::chip_btn(label, sort == id, go("albums", id));
            let chips = Row::with_children(SORTS.map(chip)).spacing(8);
            column![bold("Albums", 32.0), chips].spacing(16)
        }
    };
    let cards = match kind {
        "artists" => {
            let artists = app.listed(&app.route, |(artists, _, _): &Trio| artists);
            artists.map(|a| card_grid(app, a.len(), |n| artist_card(app, a.at(n))))
        }
        _ => album_grid(app),
    };
    let head = container(head).padding(Padding::new(PAD).top(72).bottom(0));
    column![head.height(grid_y(app)), cards].into()
}

pub(super) fn genre<'a>(app: &'a App, name: &'a str) -> El<'a> {
    let genres = app.data::<Vec<Genre>>("genres");
    let place = genres.and_then(|genres| genres.iter().position(|g| g.name == name));
    let color = theme::hue(place.unwrap_or_else(|| name.bytes().map(usize::from).sum()));
    let height = grid_y(app) - PAD - 40.0;
    let title = container(huge(name, app.main_w() - 2.0 * PAD)).padding(PAD);
    let title = title.width(Fill).height(height).align_bottom(height);
    let stops = [(0.0, color), (1.0, theme::limit(color, theme::DEEP))];
    let body = column![
        Space::new().height(PAD),
        container(heading("Albums", None)).height(32),
        Space::new().height(8),
        album_grid(app)
    ];
    let body = fade(theme::dim(color, 0.4), 232.0, body.width(Fill));
    column![back(&stops, None, title), body].into()
}

pub(super) fn folders(app: &App) -> El<'_> {
    let (width, row_height) = (app.main_w() - 2.0 * PAD, app.row_h());
    let line = |glyph: char, name, url, open: Message| -> El<'_> {
        let is_current = |s: &Song| !str::is_empty(url) && *s.url == *url;
        let current = app.current_song().is_some_and(is_current);
        let glyph = icon(glyph, 20.0).color(SUB).center();
        let glyph = container(glyph).center(row_height - 16.0);
        let glyph = glyph.style(fill(ELEVATED, 4.0)).into();
        let color = if current { ACCENT } else { TEXT };
        button(media(glyph, name, url, width - 80.0, color))
            .padding([8, 16])
            .width(Fill)
            .height(row_height)
            .style(theme::track(0.0))
            .on_press(open)
            .into()
    };
    let key = app.route.as_str();
    let artists = app.data::<Vec<Artist>>(key).map_or(&[][..], |a| a);
    let stations = app.data::<Vec<Song>>(key);
    let stations = stations.map(|songs| ("Radio stations", &songs[..]));
    let folder = app.data::<(String, Vec<Song>)>(key);
    let folder = folder.map(|(name, songs)| (&**name, &songs[..]));
    let (name, songs) = folder.or(stations).unwrap_or(("Folders", &[]));
    let columns = columns(app, false, false, songs.len());
    let count = artists.len() + songs.len();
    let shown = visible(app, DIR_Y, row_height, count, 6);
    let rows = shown.clone().map(|n| {
        let Some(n) = n.checked_sub(artists.len()) else {
            let artist = &artists[n];
            return line(icon::FOLDER, &artist.name, "", go("folder", &artist.id));
        };
        let song = &songs[n];
        if song.is_dir {
            return line(icon::FOLDER, &song.title, "", go("folder", &song.id));
        }
        if song.url.is_empty() {
            return track(app, song, n, key, columns, false);
        }
        let play = Message::Play(vec![song.clone()], 0, song.title.to_string());
        line(icon::RADIO, &song.title, &song.url, play)
    });
    let title = container(ell(name, width, 32.0, Bold)).height(DIR_Y);
    let list = container(gaps(shown, count, row_height, rows));
    column![
        title.padding(Padding::new(PAD).top(72)),
        list.padding(Padding::new(PAD).top(0))
    ]
    .into()
}
