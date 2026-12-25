use super::*;

pub(super) type Header<'a> = (&'a str, Color, Option<Columns>);

pub(super) struct Page<'a> {
    pub(super) art: El<'a>,
    pub(super) kind: &'static str,
    pub(super) title: &'a str,
    pub(super) meta: El<'a>,
    pub(super) color: Color,
    pub(super) tools: Vec<El<'a>>,
    pub(super) playable: bool,
}

const FACE: f32 = 24.0;

pub(super) fn art_px(app: &App) -> f32 {
    (128.0 + (app.main_w() - 600.0) * 104.0 / 424.0).clamp(128.0, 232.0)
}

pub(super) fn banner_h(app: &App) -> f32 {
    (app.view_size().1 * 0.4).clamp(340.0, 500.0).round()
}

pub fn banner(app: &App) -> Option<String> {
    let artist = app.data::<ArtistPage>(&app.route);
    let (artist, _) = artist.filter(|_| app.cfg.settings.banners)?;
    let Some(url) = app.data::<String>(&artist.banner_key()) else {
        return Some(String::new());
    };
    let aspect = (app.pane_w() / banner_h(app) * 10.0).round().max(1.0);
    (!url.is_empty()).then(|| format!("b{aspect}:{url}"))
}

fn info_w(app: &App) -> f32 {
    app.main_w() - 3.0 * PAD - art_px(app)
}

pub fn hero_h(app: &App) -> f32 {
    art_px(app) + PAD + HEADER_TOP
}

pub fn sticky_steps(app: &App) -> [f32; 4] {
    [
        grid_y(app) - 120.0,
        hero_h(app) - 24.0,
        banner_h(app) - 24.0,
        list_y(app) - HEAD - TITLE_BAR,
    ]
}

pub(super) fn own_playlist(app: &App) -> Option<&PlaylistPage> {
    let page = app.data::<PlaylistPage>(&app.route);
    page.filter(|(playlist, _)| app.owns(playlist))
}

pub(super) fn has_songs((playlist, songs): &PlaylistPage) -> bool {
    !songs.is_empty() || playlist.song_count > 0
}

pub(super) fn finder_text(app: &App) -> &str {
    app.search.songs.as_deref().unwrap_or("").trim()
}

pub fn add_songs(app: &App) -> impl Iterator<Item = &Song> {
    let find = finder_text(app);
    let played = find.is_empty().then(|| recent(app)).into_iter().flatten();
    let found = (!find.is_empty()).then(|| app.data::<Trio>(&format!("search:{find}")));
    let found = found.flatten().into_iter().flat_map(|(_, _, songs)| songs);
    played.chain(found).filter(|s| s.url.is_empty()).take(20)
}

pub(super) fn song_finder<'a>(app: &App, id: &'static str, radius: f32) -> Input<'a> {
    let submit = task(|a| a.type_search(a.search.songs.clone().unwrap_or_default(), 1, true));
    let find = app.search.songs.as_deref().unwrap_or("");
    let field = find_field("Search for songs", find, ELEVATED, radius).id(id);
    let field = field.on_input(|text| task(move |a| a.type_search(text.clone(), 1, false)));
    field.on_submit(submit)
}

pub(super) fn find_field<'a>(hint: &str, find: &str, color: Color, radius: f32) -> Input<'a> {
    let field = text_input(hint, find).on_submit(Message::Noop).size(14);
    let field = field.icon(theme::glass(16.0, 8.0));
    field.style(theme::input([color; 2], [color; 2], [0.0; 2], radius))
}

pub(super) fn find_box<'a>(
    app: &App,
    hint: &'a str,
    id: &'static str,
    width: f32,
    closed: impl FnOnce(Message) -> El<'a>,
) -> El<'a> {
    let Some(find) = &app.search.page else {
        return closed(task(move |a| {
            (a.recording, a.search.page) = (None, Some(String::new()));
            iced::widget::operation::focus(id)
        }));
    };
    let set_find =
        |find: Option<String>| act(move |a| (a.recording, a.search.page) = (None, find.clone()));
    let field = find_field(hint, find, ELEVATED, 4.0).id(id).width(width);
    let field = field.on_input(move |text| set_find(Some(text)));
    let field = field.padding(Padding::new(8.0).left(12).right(28));
    let close = right_center(icon_btn(icon::X, 14.0, set_find(None)));
    stack![field, close].width(width).into()
}

fn banner_hero<'a>(app: &App, key: &str, title: &'a str, meta: El<'a>, under: El<'a>) -> El<'a> {
    let height = banner_h(app);
    let photo = app.image(key, LARGE);
    let photo = photo.map(|handle| wide_photo(handle, height, 0.0));
    let shade = |alpha| BG.scale_alpha(alpha);
    let shade = bands(&[(0.0, CLEAR), (0.5, shade(0.1)), (1.0, shade(0.6))]);
    let title = down![8; huge(title, app.main_w() - 2.0 * PAD, f32::INFINITY), meta];
    let title = container(title).padding(PAD).width(Fill);
    let under = container(under).width(Fill).height(height);
    stack![under, photo, shade, centered(title.align_bottom(height))].into()
}

fn cover_hero<'a>(app: &'a App, page: Page<'a>) -> El<'a> {
    let id = app.route.strip_prefix("playlist:");
    let id = id.filter(|id| app.playlist(id).is_some_and(|p| app.owns(p)));
    let edit = |content: El<'a>| {
        let Some(id) = id else { return content };
        let edit = mouse_area(content).on_press(Message::Modal(id.into(), modal::EDIT));
        edit.interaction(iced::mouse::Interaction::Pointer).into()
    };
    let kind = || container(txt(page.kind, 14.0)).padding(padding::left(2).bottom(6));
    let playlist = app.data::<PlaylistPage>(&app.route);
    let note = playlist.map_or("", |(playlist, _)| &*playlist.comment);
    let note = (!note.is_empty()).then(|| ell(note, info_w(app) - 2.0, 14.0, Normal));
    let line = 14.0 * theme::LINE;
    let kind_h = either(page.kind.is_empty(), 0.0, line + 6.0);
    let meta_h = 13.0 + FACE + either(note.is_some(), line + 8.0, 0.0);
    let title = huge(page.title, info_w(app), art_px(app) + 2.0 - kind_h - meta_h);
    let meta = down![8; note.map(|note| note.color(SUB)), page.meta];
    let meta = container(meta).padding(padding::left(2).top(13));
    let info = down![0; (!page.kind.is_empty()).then(kind), edit(title.into()), meta];
    let art = container(edit(page.art)).padding(padding::bottom(2));
    let hero = row![art, info].spacing(PAD - 2.0).align_y(iced::Bottom);
    let hero = hero.padding(Padding::new(PAD).top(HEADER_TOP).bottom(22));
    centered(hero.width(Fill).height(hero_h(app)))
}

pub(super) fn page<'a>(app: &'a App, mut page: Page<'a>, body: El<'a>) -> El<'a> {
    let low = theme::deep(page.color);
    let colors = [(0.0, theme::limit(page.color, theme::HEAD)), (1.0, low)];
    let tools = std::mem::take(&mut page.tools);
    let playable = page.playable;
    let hero = match banner(app) {
        Some(key) => banner_hero(app, &key, page.title, page.meta, bands(&colors)),
        None => back(&colors, None, cover_hero(app, page)),
    };
    let has_table = matches!(route_kind(app), "album" | "playlist" | "liked" | "songs");
    let view = (playable && has_table).then(|| {
        let (compact, list) = ((icon::COMPACT, "Compact"), (icon::LIST, "List"));
        let (glyph, label) = either(app.cfg.settings.compact, compact, list);
        let order = ORDER[usize::from(app.playlist_sort & SORT_KEY)];
        let label = either(app.route.starts_with("playlist:"), order, label);
        let label = either(app.main_w() < 600.0, "", label);
        container(picker(app, MenuKind::View, label, glyph)).padding(padding::right(8))
    });
    let play = playable.then(|| {
        let label = either(is_current(app, &app.route) && app.playing, "Pause", "Play");
        tip(play_btn(app, 56.0, &app.route, 1.0), label, Top)
    });
    let shuffle = playable.then(|| {
        let shuffle = Message::PlayPage(app.route.clone(), 1);
        tip(
            tool_btn(icon(icon::SHUFFLE_BIG, 32.0), shuffle),
            "Shuffle",
            Top,
        )
    });
    let bar = across![PAD; play, shuffle].extend(tools).push(view);
    let bar = bar.padding([0.0, PAD]).height(BAR);
    let [r, g, b] = [low.r, low.g, low.b].map(|part| part * 0.7 + 0.3 * theme::PANEL.r);
    down![0; hero, fade(Color::from_rgb(r, g, b), 173.0, down![0; bar, body])].into()
}

fn owner_line<'a>(app: &App, user: &'a str, rest: String) -> El<'a> {
    let room = info_w(app) - (2.0 + FACE + 8.0);
    let facts = theme::width(&rest, 14.0, Normal).min(room);
    let name = theme::width(user, 14.0, Bold).min(room - facts);
    let user = across![8; avatar(user, FACE), ell(user, room - facts, 14.0, Bold)];
    across![0; user, ell(rest, room - name, 14.0, Normal).color(SUB)].into()
}

fn album_meta<'a>(app: &'a App, album: &'a Album) -> El<'a> {
    let mut names: Vec<_> = album.artists.iter().map(|a| (&*a.id, &*a.name)).collect();
    if names.is_empty() {
        names.push((&album.artist_id, &album.artist));
    }
    let face = album.artists.first().map(|a| &*a.cover);
    let face = face.filter(|id| !id.is_empty()).unwrap_or(&album.artist_id);
    let face = (names.len() == 1).then(|| cover(app, face, FACE, true));
    let count = plural(album.song_count, "song");
    let rest = format!("{DOT}{}{count}, {}", year(album), fmt_long(album.duration));
    let width = |label: &str| theme::width(label, 14.0, Bold);
    let meta_w = info_w(app) - 2.0 - either(face.is_some(), FACE + 8.0, 0.0);
    let first = width(names[0].1).min(meta_w / 2.0);
    let names_w = (meta_w - theme::width(&rest, 14.0, Normal)).max(first);
    let mut room = names_w;
    let links = artist_links(names, DOT, &mut room, (14.0, Bold, TEXT));
    let lead = across![8; face, links.height(FACE).align_y(Center)];
    across![0; lead, ell(rest, meta_w - names_w + room, 14.0, Normal).color(SUB)].into()
}

pub(super) fn detail<'a>(app: &'a App, route: &str) -> Option<(El<'a>, Header<'a>)> {
    let key = app.route.as_str();
    let (songs, title, data) = app.songs_of(key)?;
    let size = art_px(app);
    let mut tools = Vec::with_capacity(3);
    let (kind, art, meta, color, playable, count) = match route {
        "album" => {
            let (a, _) = data.downcast_ref::<AlbumPage>()?;
            let art = large_cover(app, &a.cover, size, false);
            let heart = heart_btn(app, ALBUM, &a.id, a.starred, 32.0);
            let menu = dots(format!("album:{}", a.id));
            tools.extend([heart, menu, horizontal().into()]);
            let color = head_color(app, &a.cover);
            let meta = album_meta(app, a);
            let count = a.song_count as usize;
            (release_kind(a).0, art, meta, color, true, count)
        }
        "playlist" => {
            let page = data.downcast_ref::<PlaylistPage>()?;
            let (p, _) = page;
            let playable = has_songs(page);
            let kind = either(p.public, "Public Playlist", "Private Playlist");
            let count = plural(p.song_count, "song");
            let rest = format!("{DOT}{count}, {}", fmt_long(p.duration));
            let rest = either(p.song_count > 0, rest, String::new());
            let find = playable.then(|| {
                let open = |message| tool_btn(icon(icon::SEARCH, 20.0), message).into();
                find_box(app, "Search in playlist", "plfind", 220.0, open)
            });
            let menu = dots(format!("playlist:{}", p.id));
            tools.extend([menu, horizontal().into(), find.into()]);
            let art = large_cover(app, &p.cover, size, false);
            let meta = owner_line(app, &p.owner, rest);
            let color = head_color(app, &p.cover);
            (kind, art, meta, color, playable, p.song_count as usize)
        }
        "liked" => {
            let lib = data.downcast_ref::<Lib>()?;
            let mut rest = format!("{DOT}{}", plural(songs.len() as u32, "song"));
            if !songs.is_empty() {
                let sum = || lib.songs.iter().map(|s| s.duration).sum();
                rest = format!("{rest}, {}", fmt_long(*lib.duration.get_or_init(sum)));
            }
            tools.push(horizontal().into());
            let meta = owner_line(app, user(app), rest);
            let playable = !songs.is_empty();
            ("Playlist", liked_art(size), meta, LIKED, playable, 0)
        }
        "songs" => {
            const SORTS: [(&str, &str); 8] = pairs! {
                "name" => "Title", "artist" => "Artist", "album" => "Album",
                "newest" => "Recently added", "recent" => "Recently played",
                "frequent" => "Most played", "year" => "Year", "rating" => "Rating"
            };
            let total = data
                .downcast_ref::<SongsPage>()
                .map_or(songs.len(), |p| p.1);
            let count = total.max(songs.len());
            let native = app.session.as_ref().is_some_and(|s| s.server.native);
            let rest = native.then(|| format!("{DOT}{}", plural(count as u32, "song")));
            let sort = native.then(|| {
                let saved = key.strip_prefix("songs:").unwrap_or("name");
                settings::choice_box(SORTS, saved, |sort| go("songs", sort), true)
            });
            tools.extend([horizontal().into(), sort.into()]);
            let glyph = icon(icon::MUSIC, 0.0).color(ACCENT);
            let art = art(size, glyph, SONGS_BG);
            let meta = owner_line(app, user(app), rest.unwrap_or_default());
            ("Library", art, meta, color!(0x1e6b52), total > 0, count)
        }
        _ => return None,
    };
    let top = Page {
        art: wrap(art, Mode::Glow),
        kind,
        title,
        meta,
        color,
        tools,
        playable,
    };
    let mut columns = columns(app, true, route != "album", songs.0, count);
    if route == "album" && columns.second > 0.0 {
        let both = columns.title + columns.second;
        let part = (app.main_w() - 2.0 * PAD - 80.0 - columns.number) / 7.0;
        (columns.title, columns.second) = (4.0 * part, both - 4.0 * part);
    }
    let head = (title, color, (!songs.is_empty()).then_some(columns));
    let body = track_body(app, &songs, columns);
    Some((page(app, top, body), head))
}

fn finder<'a>(app: &'a App, playlist: &'a Playlist, required: bool) -> El<'a> {
    let in_panel = app.side() == panel::ADD;
    if !required && (in_panel || app.search.songs.is_none()) {
        let open = (!in_panel).then_some(Message::Panel(panel::ADD));
        let more = press(bold("Find more", 14.0), 0, theme::link(TEXT), open);
        return container(more).padding([16.0, PAD]).into();
    }
    let title = bold("Find songs for your playlist", 24.0).width(Fill);
    let close = (!required).then(|| tool_btn(icon(icon::X, 24.0), act(|a| a.search.songs = None)));
    let field = song_finder(app, "plmore", 4.0).width(360);
    let width = (app.main_w() - 2.0 * PAD - 200.0) / 2.0;
    let count = either(finder_text(app).is_empty(), 0, 10);
    let rows = add_songs(app).take(count).map(|s| {
        let art = cover(app, &s.cover, 40.0, false);
        let album = ell(&*s.album, width - 16.0, 14.0, Normal).color(SUB);
        let add = Message::AddToPlaylist(playlist.id.clone(), vec![s.id.clone()]);
        let song = media(art, &s.title, &*s.artist, width - 52.0, TEXT);
        let line = across![12; song, container(album).width(width), horizontal(), pill("Add", add)];
        hot_row(app, format!("add:{}", s.id), line.padding([4, 8]))
    });
    let head = across![0; title, close];
    let body = down![16; head, field.padding([10, 12]), Column::with_children(rows)];
    body.padding([16.0, PAD]).into()
}

fn album_notes<'a>(app: &'a App, album: &'a Album) -> El<'a> {
    let year = (album.year > 0).then(|| album.year.to_string());
    let day = Some(date(&album.release_date, true)).filter(|day| !day.is_empty());
    let label = (!album.labels.is_empty()).then(|| {
        let year = year.as_ref().map(|y| format!("{y} ")).unwrap_or_default();
        sub(format!("\u{2117} {year}{}", album.labels.join(", ")), 12.0)
    });
    let notes = down![2; day.or(year).map(|day| sub(day, 14.0)), label];
    let page = app.data::<ArtistPage>(&format!("artist:{}", album.artist_id));
    let artist = page.map_or("", |(artist, _)| &*artist.name);
    let albums = page.into_iter().flat_map(|(_, albums)| albums);
    let more = albums.filter(|a| a.id != album.id).take(app.grid().0);
    let more = more.map(|a| {
        let year = either(a.year > 0, a.year.to_string(), String::new());
        album_card(app, a, year)
    });
    let all = Some(format!("discography:{}", album.artist_id));
    let more = shelf(app, format!("More by {artist}"), all, more);
    let notes = notes.padding(Padding::from([0.0, PAD]).top(9));
    down![66; notes, more].padding(padding::bottom(PAD)).into()
}

fn track_body<'a>(app: &'a App, songs: &Rows<'a, Song>, columns: Columns) -> El<'a> {
    let liked = app.route == "liked";
    let loaded = liked || app.pages.cache.contains_key(&app.route);
    let own = own_playlist(app);
    let edits = app.owns_playlist(&app.route);
    let is_new = edits && own.is_some_and(|own| !has_songs(own));
    let tool = |glyph, label, on, message| {
        let label = across![8; icon(glyph, 16.0), bold(label, 14.0)];
        let shades = either(on, [TEXT; 3], [0.1, 0.2, 0.2].map(tint));
        let style = theme::solid(shades, either(on, BG, TEXT));
        press(label, Padding::new(6.0).left(12).right(16), style, message)
    };
    let tools = own.filter(|_| !is_new).map(|(playlist, _)| {
        let (adds, add) = (app.side() == panel::ADD, Message::Panel(panel::ADD));
        let add = edits.then(|| tool(icon::PLUS, "Add", adds, add));
        let edit = Message::Modal(playlist.id.clone(), modal::EDIT);
        let edit = tool(icon::PENCIL, "Name & details", false, edit);
        row![add, edit].spacing(8).padding([6.0, PAD])
    });
    let has_table = !is_new && !(liked && songs.is_empty());
    let head = has_table.then(|| table_head(app, columns, 16.0));
    let rows = track_rows(app, songs, columns);
    let none = (loaded && songs.is_empty() && !is_new).then(|| -> El<'a> {
        if !liked {
            return note("There are no songs to show.", 16.0, PAD);
        }
        let title = bold("Songs that you like show here", 32.0);
        let hint = txt("To save a song, click the plus icon.", 16.0);
        let none = empty_state(None, title, hint, "Find songs");
        container(none).center_x(Fill).padding(64).into()
    });
    let find = own.filter(|_| edits && (loaded || is_new));
    let album = app.data::<AlbumPage>(&app.route).filter(|_| loaded);
    let notes = album.map(|(album, _)| album_notes(app, album));
    let body = down![0; tools, head, rows, none, find.map(|(p, _)| finder(app, p, is_new)), notes];
    body.into()
}

pub(super) fn empty_state<'a>(
    glyph: Option<El<'a>>,
    title: Text<'a>,
    hint: Text<'a>,
    find: &'a str,
) -> El<'a> {
    let style = theme::solid([TEXT, color!(0xf0f0f0), color!(0xb7b7b7)], BG);
    let search = Message::Nav("search".into());
    let find = press(bold(find, 16.0), [12, 32], style, search);
    let find = container(find).padding(padding::top(either(glyph.is_some(), 32, 16)));
    let body = down![8; down![40; glyph, title].align_x(Center), hint.align_x(Center), find];
    body.align_x(Center).into()
}

fn sticky_bar<'a>(content: impl Into<El<'a>>, color: Color) -> El<'a> {
    let content = container(content).padding([0.0, PAD]).center_y(TITLE_BAR);
    let style = fill(theme::deep(color), 0.0);
    container(centered(content.width(Fill))).style(style).into()
}

pub fn title_bar<'a>(app: &App, route: &str, title: &'a str, color: Color, plays: bool) -> El<'a> {
    let play = plays.then(|| play_btn(app, 48.0, route, 1.0));
    let title = ell(title, app.main_w() - 120.0, 24.0, Bold);
    sticky_bar(across![16; play, title], color)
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
    let [grid, hero, banner_end, list] = sticky_steps(app);
    if let Some(discography) = Discography::of(app) {
        return (offset > grid).then_some(discography)?.sticky(app, offset);
    }
    if offset <= hero {
        return None;
    }
    if app.route == "profile" {
        let name = ell(user(app), app.main_w() - 2.0 * PAD, 24.0, Bold);
        return Some(sticky_bar(name, initial(user(app)).1));
    }
    if let Some((artist, _)) = app.data::<ArtistPage>(&app.route) {
        let banner = banner(app);
        let color = head_color(app, banner.as_deref().unwrap_or(&artist.cover));
        let bar = || title_bar(app, &app.route, &artist.name, color, true);
        return (offset > either(banner.is_some(), banner_end, hero)).then(bar);
    }
    let (title, color, columns) = header?;
    let bar = title_bar(app, &app.route, title, color, columns.is_some());
    let columns = columns.filter(|_| offset > list);
    let head = columns.map(|columns| centered(table_head(app, columns, 0.0)));
    Some(down![0; bar, head.map(|head| container(head).style(fill(ELEVATED, 0.0)))].into())
}
