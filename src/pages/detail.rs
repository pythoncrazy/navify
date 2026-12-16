use super::*;

pub(super) type TrackList<'a> = (Page<'a>, Rows<'a, Song>, Columns);
pub(super) type Header<'a> = (&'a str, Color, Option<Columns>);

pub(super) struct Page<'a> {
    pub(super) art: El<'a>,
    pub(super) kind: &'static str,
    pub(super) title: &'a str,
    pub(super) meta: El<'a>,
    pub(super) color: Color,
    pub(super) tools: Vec<El<'a>>,
}

pub fn art_px(app: &App) -> f32 {
    (128.0 + (app.main_w() - 600.0) * 104.0 / 424.0).clamp(128.0, 232.0)
}

pub fn banner_h(app: &App) -> f32 {
    (app.view_size().1 * 0.4).clamp(340.0, 500.0).round()
}

pub fn banner(app: &App) -> Option<String> {
    let artist = app.data::<ArtistPage>(&app.route);
    let (artist, _) = artist.filter(|_| app.cfg.settings.banners)?;
    let Some(url) = app.data::<String>(&artist.banner_key()) else {
        return Some(String::new());
    };
    let aspect = (app.pane_w() / banner_h(app) * 10.0).round();
    (!url.is_empty()).then(|| format!("b{aspect}:{url}"))
}

pub fn hero_h(app: &App) -> f32 {
    art_px(app) + PAD + 72.0
}

pub(super) fn own_playlist(app: &App) -> Option<&PlaylistPage> {
    let page = app.data::<PlaylistPage>(&app.route);
    page.filter(|(playlist, _)| app.owns(playlist))
}

pub fn add_songs(app: &App) -> impl Iterator<Item = &Song> {
    let find = app.song_finder.as_deref().unwrap_or("").trim();
    let found = app.data::<Trio>(&format!("search:{find}"));
    let found = found.map_or(&[][..], |(_, _, songs)| songs);
    let songs = either(find.is_empty(), &app.recent[..], found);
    songs.iter().filter(|s| s.url.is_empty()).take(20)
}

pub(crate) fn finder_songs(app: &App) -> impl Iterator<Item = &Song> {
    let find = app.song_finder.as_deref().unwrap_or("").trim();
    add_songs(app).take(if find.is_empty() { 0 } else { 10 })
}

pub(super) fn song_finder<'a>(app: &App, id: &'static str, radius: f32) -> Input<'a> {
    let submit = task(|a| a.type_search(a.song_finder.clone().unwrap_or_default(), 1, true));
    text_input("Search for songs", app.song_finder.as_deref().unwrap_or(""))
        .id(id)
        .on_input(|text| task(move |a| a.type_search(text.clone(), 1, false)))
        .on_submit(submit)
        .icon(theme::glass(16.0, 8.0))
        .style(theme::input([ELEVATED; 2], [ELEVATED; 2], [0.0; 2], radius))
}

pub(super) fn find_box<'a>(
    app: &App,
    hint: &'a str,
    id: &'static str,
    width: f32,
    closed: impl FnOnce(Message) -> El<'a>,
) -> El<'a> {
    let Some(find) = &app.playlist_search else {
        return closed(task(move |a| {
            (a.recording, a.playlist_search) = (None, Some(String::new()));
            iced::widget::operation::focus(id)
        }));
    };
    let field = text_input(hint, find)
        .id(id)
        .on_input(|text| {
            act(move |a| (a.recording, a.playlist_search) = (None, Some(text.clone())))
        })
        .on_submit(Message::Noop)
        .style(theme::input([ELEVATED; 2], [BG; 2], [0.0; 2], 4.0))
        .icon(theme::glass(16.0, 8.0))
        .size(14)
        .padding(Padding::new(8.0).left(12).right(28))
        .width(width);
    let close = act(|a| (a.recording, a.playlist_search) = (None, None));
    let close = container(icon_btn(icon::X, 14.0, close)).align_right(Fill);
    stack![field, close.center_y(Fill)].width(width).into()
}

fn banner_hero<'a>(app: &App, key: &str, title: &'a str, meta: El<'a>, under: El<'a>) -> El<'a> {
    let height = banner_h(app);
    let photo = app.image(key, LARGE).map(|handle| {
        let photo = image(handle).width(Fill).height(height);
        photo.content_fit(ContentFit::Fill)
    });
    let shade = |alpha| BG.scale_alpha(alpha);
    let shade = bands(&[(0.0, CLEAR), (0.5, shade(0.1)), (1.0, shade(0.6))]);
    let title = down![8; huge(title, app.main_w() - 2.0 * PAD), meta];
    let title = container(title).padding(PAD).width(Fill);
    let title = centered(title.height(height).align_bottom(height));
    let under = container(under).width(Fill).height(height);
    stack![under, photo, container(shade).height(height), title].into()
}

fn cover_hero<'a>(app: &App, page: Page<'a>) -> El<'a> {
    let id = app.route.strip_prefix("playlist:");
    let id = id.filter(|id| app.playlist(id).is_some_and(|p| app.owns(p)));
    let edit = |content: El<'a>| {
        let Some(id) = id else { return content };
        let edit = mouse_area(content).on_press(Message::Modal(id.into(), EDIT_PLAYLIST));
        edit.interaction(iced::mouse::Interaction::Pointer).into()
    };
    let kind = || container(txt(page.kind, 14.0)).padding(padding::left(2).bottom(6));
    let kind = (!page.kind.is_empty()).then(kind);
    let title = huge(page.title, app.main_w() - 3.0 * PAD - art_px(app));
    let meta = container(page.meta).padding(padding::left(2));
    let info = down![0; kind, edit(title.into()), Space::new().height(13), meta];
    let art = container(edit(page.art)).padding(padding::bottom(2));
    let hero = row![art, info].spacing(PAD - 2.0).align_y(iced::Bottom);
    let hero = container(hero).padding(Padding::new(PAD).top(72.0).bottom(22));
    centered(hero.width(Fill).height(hero_h(app)))
}

fn is_empty_list(app: &App) -> bool {
    let playlist = app.data::<PlaylistPage>(&app.route);
    let songs = app.data::<SongsPage>(&app.route);
    let index = app.data::<Vec<u32>>(&app.route);
    let liked = app.data::<Lib>("lib").filter(|_| app.route == "liked");
    playlist.is_some_and(|(p, songs)| songs.is_empty() && p.song_count == 0)
        || songs.is_some_and(|(_, total)| *total == 0)
        || index.is_some_and(Vec::is_empty)
        || liked.is_some_and(|lib| lib.songs.is_empty())
}

pub(super) fn page<'a>(app: &App, mut page: Page<'a>, body: El<'a>) -> El<'a> {
    let low = theme::deep(page.color);
    let colors = [(0.0, theme::limit(page.color, theme::HEAD)), (1.0, low)];
    let tools = std::mem::take(&mut page.tools);
    let hero = match banner(app) {
        Some(key) => banner_hero(app, &key, page.title, page.meta, bands(&colors)),
        None => back(&colors, None, cover_hero(app, page)),
    };
    let playable = app.route != "profile" && !is_empty_list(app);
    let has_table = matches!(route_kind(app), "album" | "playlist" | "liked" | "songs");
    let view = (playable && has_table).then(|| {
        let is_compact = app.cfg.settings.compact;
        let glyph = either(is_compact, icon::COMPACT, icon::LIST);
        let label = either(is_compact, "Compact", "List");
        let order = ORDER[usize::from(app.playlist_sort & SORT_KEY)];
        let label = either(app.route.starts_with("playlist:"), order, label);
        container(picker(app, MenuKind::View, label, glyph)).padding(padding::right(8))
    });
    let play = playable.then(|| play_btn(app, 56.0, &app.route, 1.0));
    let shuffle = Message::PlayPage(app.route.clone(), 1);
    let shuffle = playable.then(|| tool_btn(icon(icon::SHUFFLE_BIG, 32.0), shuffle));
    let bar = row![play, shuffle].extend(tools).push(view);
    let bar = container(bar.spacing(PAD).align_y(Center)).center_y(BAR);
    let [r, g, b] = [low.r, low.g, low.b].map(|part| part * 0.7 + 0.3 * theme::PANEL.r);
    let top = Color::from_rgb(r, g, b);
    let body = down![0; bar.padding([0.0, PAD]), body];
    down![0; hero, fade(top, 173.0, body)].into()
}

fn owner_line<'a>(user: &'a str, rest: String) -> El<'a> {
    across![0; across![8; avatar(user, 24.0), bold(user, 14.0)], sub(rest, 14.0)].into()
}

pub fn spring<'a>() -> El<'a> {
    Space::new().width(Fill).into()
}

fn album_list<'a>(app: &'a App, (album, songs): &'a AlbumPage) -> TrackList<'a> {
    let mut names: Vec<_> = album.artists.iter().map(|a| (&*a.id, &*a.name)).collect();
    if names.is_empty() {
        names.push((&album.artist_id, &album.artist));
    }
    let face = album.artists.first().map(|a| &*a.cover);
    let face = face.filter(|id| !id.is_empty()).unwrap_or(&album.artist_id);
    let face = (names.len() == 1).then(|| cover(app, face, 24.0, true));
    let links = names.iter().enumerate().map(|(n, (id, name))| {
        let dot = either(n > 0, DOT, "");
        let label = bold(format!("{dot}{name}"), 14.0);
        let link = link_btn(label, TEXT, go("artist", id));
        let width = |label| theme::width(label, 14.0, Bold);
        theme::underline(link, width(dot), width(name), 14.0)
    });
    let links = Row::with_children(links).height(24).align_y(Center);
    let count = plural(album.song_count, "song");
    let year = (album.year > 0).then(|| format!("{DOT}{}", album.year));
    let year = year.unwrap_or_default();
    let rest = format!("{year}{DOT}{count}, {}", fmt_long(album.duration));
    let lead = across![8; face, links];
    let liked = app.star_state(ALBUM, &album.id).unwrap_or(album.starred);
    let heart = heart_btn(ALBUM, &album.id, liked, 32.0);
    let page = Page {
        art: wrap(
            large_cover(app, &album.cover, art_px(app), false),
            Mode::Glow,
        ),
        kind: release_kind(album).0,
        title: &album.name,
        meta: across![0; lead, sub(rest, 14.0)].into(),
        color: head_color(app, &album.cover),
        tools: vec![heart, dots(album_menu(album)), spring()],
    };
    let mut columns = columns(app, true, false, songs.len().max(album.song_count as usize));
    if columns.second > 0.0 {
        let both = columns.title + columns.second;
        let part = (app.main_w() - 2.0 * PAD - 80.0 - columns.number) / 7.0;
        (columns.title, columns.second) = (4.0 * part, both - 4.0 * part);
    }
    (page, Rows(songs, None), columns)
}

fn playlist_list<'a>(app: &'a App, (playlist, songs): &'a PlaylistPage) -> TrackList<'a> {
    let count = plural(playlist.song_count, "song");
    let rest = format!("{DOT}{count}, {}", fmt_long(playlist.duration));
    let rest = either(playlist.song_count > 0, rest, String::new());
    let comment = (!playlist.comment.is_empty()).then(|| sub(&playlist.comment, 14.0));
    let meta = down![0; comment, owner_line(&playlist.owner, rest)];
    let count = songs.len().max(playlist.song_count as usize);
    let find = (count > 0).then(|| {
        let open = |message| tool_btn(icon(icon::SEARCH, 20.0), message).into();
        find_box(app, "Search in playlist", "plfind", 220.0, open)
    });
    let menu = MenuKind::Playlist(playlist.clone());
    let page = Page {
        art: wrap(
            large_cover(app, &playlist.cover, art_px(app), false),
            Mode::Glow,
        ),
        kind: either(playlist.public, "Public Playlist", "Private Playlist"),
        title: &playlist.name,
        meta: meta.spacing(8).into(),
        color: head_color(app, &playlist.cover),
        tools: vec![dots(menu), spring(), find.into()],
    };
    let rows = app.songs_of(&app.route);
    let songs = rows.map_or(Rows(songs, None), |(rows, _)| rows);
    let count = songs.len().max(playlist.song_count as usize);
    (page, songs, columns(app, true, true, count))
}

fn liked_list(app: &App) -> Option<TrackList<'_>> {
    let (songs, _) = app.songs_of("liked")?;
    let length = (!songs.is_empty()).then(|| {
        let lib = app.data::<Lib>("lib").expect("loaded liked songs");
        let sum = || lib.songs.iter().map(|s| s.duration).sum();
        format!(", {}", fmt_long(*lib.duration.get_or_init(sum)))
    });
    let count = plural(songs.len() as u32, "song");
    let rest = format!("{DOT}{count}{}", length.unwrap_or_default());
    let page = Page {
        art: wrap(liked_art(art_px(app)), Mode::Glow),
        kind: "Playlist",
        title: "Liked Songs",
        meta: owner_line(user(app), rest),
        color: LIKED,
        tools: vec![spring()],
    };
    let columns = columns(app, true, true, songs.len());
    Some((page, songs, columns))
}

fn song_list(app: &App) -> Option<TrackList<'_>> {
    const SORTS: [(&str, &str); 8] = pairs! {
        "name" => "Title", "artist" => "Artist", "album" => "Album", "newest" => "Recently added",
        "recent" => "Recently played", "frequent" => "Most played", "year" => "Year",
        "rating" => "Rating"
    };
    let key = app.route.as_str();
    let (songs, _) = app.songs_of(key)?;
    let total = app.data::<SongsPage>(key).map_or(0, |(_, total)| *total);
    let count = total.max(songs.len());
    let native = app.session.as_ref().is_some_and(|s| s.server.native);
    let rest = native.then(|| format!("{DOT}{}", plural(count as u32, "song")));
    let sort = native.then(|| {
        let saved = key.strip_prefix("songs:").unwrap_or("name");
        let saved = SORTS.iter().find(|(id, _)| *id == saved);
        let saved = saved.map(|(_, label)| *label);
        let open = |label: &str| {
            let sort = SORTS.iter().find(|(_, l)| *l == label);
            go("songs", sort.expect("a sort label").0)
        };
        let sort = pick_list(SORTS.map(|(_, label)| label), saved, open);
        let sort = sort.text_size(14).padding([8, 12]);
        sort.style(theme::pick(true)).menu_style(theme::pick_menu)
    });
    let glyph = icon(icon::MUSIC, 0.0).color(ACCENT);
    let page = Page {
        art: wrap(art(art_px(app), glyph, SONGS_BG), Mode::Glow),
        kind: "Library",
        title: "Songs",
        meta: owner_line(user(app), rest.unwrap_or_default()),
        color: color!(0x1e6b52),
        tools: vec![spring(), sort.into()],
    };
    Some((page, songs, columns(app, true, true, count)))
}

pub(super) fn track_list(app: &App) -> Option<TrackList<'_>> {
    let key = app.route.as_str();
    let album = app.data(key).map(|page| album_list(app, page));
    let playlist = || app.data(key).map(|page| playlist_list(app, page));
    album.or_else(playlist).or_else(|| match route_kind(app) {
        "liked" => liked_list(app),
        "songs" => song_list(app),
        _ => None,
    })
}

fn finder<'a>(app: &'a App, playlist: &'a Playlist, required: bool) -> El<'a> {
    let in_panel = app.panel == ADD_PANEL;
    if !required && (in_panel || app.song_finder.is_none()) {
        let open = (!in_panel).then_some(Message::Panel(ADD_PANEL));
        let more = press(bold("Find more", 14.0), 0, theme::link(TEXT), open);
        return container(more).padding([16.0, PAD]).into();
    }
    let title = bold("Find songs for your playlist", 24.0).width(Fill);
    let close = act(|a| a.song_finder = None);
    let close = (!required).then(|| tool_btn(icon(icon::X, 24.0), close));
    let field = song_finder(app, "plmore", 4.0).width(360).size(14);
    let width = (app.main_w() - 2.0 * PAD - 200.0) / 2.0;
    let rows = finder_songs(app).map(|s| {
        let art = cover(app, &s.cover, 40.0, false);
        let album = ell(&*s.album, width - 16.0, 14.0, Normal).color(SUB);
        let add = Message::AddToPlaylist(playlist.id.clone(), vec![s.id.clone()]);
        let song = media(art, &s.title, &*s.artist, width - 52.0, TEXT);
        let album = container(album).width(width);
        let line = row![song, album, spring(), pill("Add", add)];
        let line = container(line.spacing(12).align_y(Center)).padding([4, 8]);
        hot_row(app, format!("add:{}", s.id), line)
    });
    let head = across![0; title, close];
    let body = down![16; head, field.padding([10, 12]), Column::with_children(rows)];
    container(body).padding([16.0, PAD]).into()
}

pub fn more_by<'a>(app: &'a App, album: &Album) -> impl Iterator<Item = &'a Album> {
    let page = app.data::<ArtistPage>(&format!("artist:{}", album.artist_id));
    let albums = page.into_iter().flat_map(|(_, albums)| albums);
    albums.filter(|a| a.id != album.id).take(app.grid().0)
}

fn album_notes<'a>(app: &'a App, album: &'a Album) -> El<'a> {
    let year = (album.year > 0).then(|| album.year.to_string());
    let day = Some(date(&album.release_date, true)).filter(|day| !day.is_empty());
    let label = (!album.labels.is_empty()).then(|| {
        let year = year.as_ref().map(|y| format!("{y} ")).unwrap_or_default();
        sub(format!("\u{2117} {year}{}", album.labels.join(", ")), 12.0)
    });
    let notes = container(down![2; day.or(year).map(|day| sub(day, 14.0)), label]);
    let more = more_by(app, album).map(|a| {
        let year = either(a.year > 0, a.year.to_string(), String::new());
        album_card(app, a, year)
    });
    let all = Some(format!("discography:{}", album.artist_id));
    let more = shelf(format!("More by {}", album.artist), all, more);
    let notes = notes.padding(Padding::from([0.0, PAD]).top(9));
    down![66; notes, more].padding(padding::bottom(PAD)).into()
}

fn playlist_tools<'a>(app: &App, playlist: &Playlist) -> El<'a> {
    let tool = |glyph, label, on, message| {
        let label = across![8; icon(glyph, 16.0), bold(label, 14.0)];
        let shades = either(on, [TEXT; 3], [0.1, 0.2, 0.2].map(tint));
        let style = theme::solid(shades, either(on, BG, TEXT));
        press(label, Padding::new(6.0).left(12).right(16), style, message)
    };
    let adds = app.panel == ADD_PANEL;
    let add = app.owns_playlist(&app.route);
    let add = add.then(|| tool(icon::PLUS, "Add", adds, Message::Panel(ADD_PANEL)));
    let edit = Message::Modal(playlist.id.clone(), EDIT_PLAYLIST);
    let edit = tool(icon::PENCIL, "Name & details", false, edit);
    let tools = container(row![add, edit].spacing(8));
    tools.padding(Padding::new(PAD).top(6).bottom(6)).into()
}

pub(super) fn detail<'a>(app: &'a App, (top, songs, columns): TrackList<'a>) -> El<'a> {
    let liked = app.route == "liked";
    let loaded = liked || app.cache.contains_key(&app.route);
    let own = own_playlist(app);
    let edits = app.owns_playlist(&app.route);
    let is_new = edits && own.is_some_and(|(p, s)| s.is_empty() && p.song_count == 0);
    let tools = own.filter(|_| !is_new).map(|(p, _)| playlist_tools(app, p));
    let has_table = !is_new && !(liked && songs.is_empty());
    let head = has_table.then(|| table_head(app, columns, 16.0));
    let rows = track_rows(app, &songs, columns);
    let none = (loaded && songs.is_empty() && !is_new).then(|| -> El<'a> {
        if !liked {
            let none = sub("There are no songs to show.", 16.0);
            return container(none).padding(PAD).into();
        }
        let title = bold("Songs that you like show here", 32.0);
        let hint = txt("To save a song, click the plus icon.", 16.0);
        let none = empty_state(None, title, hint, "Find songs");
        container(none).center_x(Fill).padding(64).into()
    });
    let find = own.filter(|_| edits && (loaded || is_new));
    let find = find.map(|(p, _)| finder(app, p, is_new));
    let album = app.data::<AlbumPage>(&app.route).filter(|_| loaded);
    let notes = album.map(|(album, _)| album_notes(app, album));
    let body = down![0; tools, head, rows, none, find, notes];
    page(app, top, body.into())
}

pub(super) fn empty_state<'a>(
    glyph: Option<El<'a>>,
    title: Text<'a>,
    hint: Text<'a>,
    find: &'a str,
) -> El<'a> {
    let shades = [TEXT, color!(0xf0f0f0), color!(0xb7b7b7)];
    let gap = either(glyph.is_some(), 32, 16);
    let open = Message::Nav("search".into());
    let find = press(bold(find, 16.0), [12, 32], theme::solid(shades, BG), open);
    let find = container(find).padding(padding::top(gap));
    let body = down![8; down![40; glyph, title].align_x(Center), hint.align_x(Center), find];
    body.align_x(Center).into()
}

fn sticky_bar<'a>(content: impl Into<El<'a>>, color: Color) -> El<'a> {
    let content = container(content).padding([0, 16]).center_y(64);
    let style = fill(theme::deep(color), 0.0);
    container(centered(content.width(Fill))).style(style).into()
}

pub fn title_bar<'a>(app: &App, route: &str, title: &'a str, color: Color, plays: bool) -> El<'a> {
    let play = plays.then(|| play_btn(app, 48.0, route, 1.0));
    let title = ell(title, app.main_w() - 120.0, 24.0, Bold);
    sticky_bar(across![8; play, title], color)
}

pub(super) fn sticky<'a>(app: &'a App, header: Option<Header<'a>>) -> Option<El<'a>> {
    let offset = app.scrolls.get(&app.route).map_or(0.0, |s| s.0);
    if lyric_line(app) == LYRIC_FREE {
        let style = theme::solid([TEXT; 3], BG);
        let follow = act(|a| a.lyric = true);
        let show = press(bold("Show the current line", 14.0), [10, 20], style, follow);
        let show = container(show).center_x(Fill).align_bottom(Fill);
        return Some(show.padding(24).into());
    }
    if let Some(discography) = Discography::of(app) {
        let shown = (offset > grid_y(app) - 120.0).then_some(discography);
        return shown.and_then(|discography| discography.sticky(app, offset));
    }
    if offset <= hero_h(app) - 24.0 {
        return None;
    }
    if app.route == "profile" {
        let name = ell(user(app), app.main_w() - 2.0 * PAD, 24.0, Bold);
        return Some(sticky_bar(name, initial(user(app)).1));
    }
    if let Some((artist, _)) = app.data::<ArtistPage>(&app.route) {
        let banner = banner(app);
        let height = either(banner.is_some(), banner_h(app), hero_h(app));
        let color = head_color(app, banner.as_deref().unwrap_or(&artist.cover));
        let bar = || title_bar(app, &app.route, &artist.name, color, true);
        return (offset > height - 24.0).then(bar);
    }
    let (title, color, columns) = header?;
    let bar = title_bar(app, &app.route, title, color, columns.is_some());
    let columns = columns.filter(|_| offset > list_y(app) - HEAD - 64.0);
    let table = columns.map(|columns| {
        container(centered(table_head(app, columns, 0.0))).style(fill(ELEVATED, 0.0))
    });
    Some(down![0; bar, table].into())
}
