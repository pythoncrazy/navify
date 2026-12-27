use super::*;

const FACE: f32 = 24.0;

pub(crate) fn art_px(app: &App) -> f32 {
    let raw = 128.0 + (app.main_w() - 600.0) * 104.0 / 424.0;
    raw.round().clamp(128.0, 232.0)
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

pub fn hero_h(app: &App) -> f32 {
    art_px(app) + PAD + HEADER_TOP
}

pub fn sticky_steps(app: &App) -> [f32; 4] {
    match route_kind(app) {
        "search" if app.route.contains(':') => [0.0, f32::INFINITY, f32::INFINITY, f32::INFINITY],
        "album" | "playlist" | "liked" | "songs" | "artist" | "discography" | "profile" => {
            let (g, h, b, l) = (grid_y(app), hero_h(app), banner_h(app), list_y(app));
            [g - 120.0, h - 24.0, b - 24.0, l - HEAD - TITLE_BAR]
        }
        _ => [f32::INFINITY; 4],
    }
}

pub(super) fn own_playlist(app: &App) -> Option<&PlaylistPage> {
    app.data::<PlaylistPage>(&app.route)
        .filter(|(p, _)| app.owns(p))
}

pub fn add_songs(app: &App) -> impl Iterator<Item = &Song> {
    let find = app.search.songs.as_deref().unwrap_or("").trim();
    let played = find.is_empty().then(|| recent(app)).into_iter().flatten();
    let found = (!find.is_empty()).then(|| app.data::<Trio>(&format!("search:{find}")));
    let found = found.flatten().into_iter().flat_map(|(_, _, songs)| songs);
    played.chain(found).filter(|s| s.url.is_empty()).take(20)
}

pub(super) fn song_finder<'a>(app: &App, id: &'static str, radius: f32) -> Input<'a> {
    let submit = task(|a| a.type_search(a.search.songs.clone().unwrap_or_default(), 1, true));
    let find = app.search.songs.as_deref().unwrap_or("");
    let on = |t: String| task(move |a| a.type_search(t.clone(), 1, false));
    let field = find_field("Search for songs", find, ELEVATED, radius);
    field.id(id).on_input(on).on_submit(submit)
}

pub(super) fn add_song_row<'a>(app: &'a App, s: &'a Song, w: f32, wide: bool, a: El<'a>) -> El<'a> {
    let tag = format!("add:{}", s.id);
    let alpha = either(hovered(app, &tag), 0.1, 0.0);
    let art = cover(app, &s.cover, either(wide, 40.0, 48.0), false);
    let album = wide.then(|| container(ell(&*s.album, w - 16.0, 14.0, Normal).color(SUB)).width(w));
    let song = media(art, &s.title, &*s.artist, either(wide, w - 52.0, w), TEXT);
    let line = across![12; song, album, wide.then(horizontal), a];
    hot_row(tag, alpha, line.padding(either(wide, [4, 8], [8, 8]))).into()
}

pub(super) fn title_bar<'a>(app: &App, route: Option<&str>, title: &'a str, c: Color) -> El<'a> {
    let play = route.map(|r| play_btn(app, 48.0, r, 1.0));
    let pad = either(play.is_some(), 120.0, 2.0 * PAD);
    let content = across![16; play, ell(title, (app.main_w() - pad).max(0.0), 24.0, Bold)];
    let content = container(content).padding([0.0, PAD]).center_y(TITLE_BAR);
    sticky_bar(content.width(Fill), theme::deep(c))
}

pub(super) fn page<'a>(
    app: &'a App,
    (art, kind, title, meta): (El<'a>, &'static str, &'a str, El<'a>),
    (color, tools, playable): (Color, Vec<El<'a>>, bool),
    body: El<'a>,
    columns: Option<Columns>,
) -> (El<'a>, Option<El<'a>>) {
    let low = theme::deep(color);
    let colors = [(0.0, theme::limit(color, theme::HEAD)), (1.0, low)];
    let banner = banner(app);
    let has_banner = banner.is_some();
    let hero = match banner {
        Some(key) => {
            let height = banner_h(app);
            let photo = app.image(&key, LARGE).map(|h| wide_photo(h, height, 0.0));
            let s = |a| BG.scale_alpha(a);
            let stops = [(0.0, CLEAR), (0.5, s(0.1)), (1.0, s(0.6))];
            let shade = back(&stops, None, Space::new().width(Fill).height(Fill));
            let head = down![8; huge(title, app.main_w() - 2.0 * PAD, f32::INFINITY), meta];
            let head = container(head).padding(PAD).width(Fill);
            let under = back(&colors, None, Space::new().width(Fill).height(height));
            stack![under, photo, shade, centered(head.align_bottom(height))].into()
        }
        None => {
            let playlist = app.data::<PlaylistPage>(&app.route);
            let id = playlist.filter(|(p, _)| app.owns(p)).map(|(p, _)| &*p.id);
            let edit = |content: El<'a>| {
                let Some(id) = id else { return content };
                let open = with(App::open_modal, (id.into(), modal::EDIT));
                let edit = mouse_area(content).on_press(open);
                edit.interaction(iced::mouse::Interaction::Pointer).into()
            };
            let info_w = app.main_w() - 3.0 * PAD - art_px(app);
            let tag = || container(txt(kind, 14.0)).padding(padding::left(2).bottom(6));
            let note = playlist.map_or("", |(p, _)| &*p.comment);
            let note = (!note.is_empty()).then(|| ell(note, info_w - 2.0, 14.0, Normal).color(SUB));
            let line = 14.0 * theme::LINE;
            let kind_h = either(kind.is_empty(), 0.0, line + 6.0);
            let meta_h = 13.0 + FACE + either(note.is_some(), line + 8.0, 0.0);
            let title = huge(title, info_w, art_px(app) + 2.0 - kind_h - meta_h);
            let meta = container(down![8; note, meta]).padding(padding::left(2).top(13));
            let info = down![0; (!kind.is_empty()).then(tag), edit(title.into()), meta];
            let art = container(edit(art)).padding(padding::bottom(2));
            let hero = row![art, info].spacing(PAD - 2.0).align_y(iced::Bottom);
            let hero = hero.padding(Padding::new(PAD).top(HEADER_TOP).bottom(22));
            let hero = centered(hero.width(Fill).height(hero_h(app)));
            back(&colors, None, hero)
        }
    };
    let has_table = matches!(route_kind(app), "album" | "playlist" | "liked" | "songs");
    let view = (playable && has_table).then(|| {
        let (compact, list) = ((icon::COMPACT, "Compact"), (icon::LIST, "List"));
        let (glyph, label) = either(app.cfg.settings.compact, compact, list);
        let key = usize::from(app.playlist_sort & SORT_KEY);
        let order = ORDER.split(',').nth(key).expect("order");
        let liked = route_kind(app) == "liked";
        let order = either(liked && key == 0, "Default order", order);
        let label = either(app.route.starts_with("playlist:") || liked, order, label);
        let label = either(app.main_w() < 600.0, "", label);
        container(picker(app, MenuKind::View, label, glyph)).padding(padding::right(8))
    });
    let play = playable.then(|| {
        let label = either(is_current(app, &app.route) && app.playing, "Pause", "Play");
        tip(play_btn(app, 56.0, &app.route, 1.0), label, Top)
    });
    let shuffle = playable.then(|| {
        let msg = Message::PlayFrom(app.route.clone(), 1, None);
        tip(tool_btn(icon(icon::SHUFFLE_BIG, 32.0), msg), "Shuffle", Top)
    });
    let bar_gap = either(app.main_w() < 500.0, 12.0, PAD);
    let bar = across![bar_gap; play, shuffle].extend(tools).push(view);
    let bar = bar.padding([0.0, PAD]).height(BAR);
    let [r, g, b] = [low.r, low.g, low.b].map(|part| part * 0.7 + 0.3 * theme::PANEL.r);
    let ([_, hero_end, banner_end, list], offset) = (sticky_steps(app), app.scroll().0);
    let sticky = (offset > either(has_banner, banner_end, hero_end)).then(|| {
        let plays = playable && (columns.is_some() || route_kind(app) == "artist");
        let bar = title_bar(app, plays.then_some(app.route.as_str()), title, color);
        let head = columns.filter(|_| offset > list);
        let head = head.map(|c| sticky_table(app, c));
        down![0; bar, head].into()
    });
    let content = down![0; hero, fade(Color::from_rgb(r, g, b), 173.0, down![0; bar, body])];
    (content.into(), sticky)
}

fn owner_line<'a>(app: &App, user: &'a str, rest: String) -> El<'a> {
    let room = app.main_w() - 3.0 * PAD - art_px(app) - (2.0 + FACE + 8.0);
    let facts = theme::width(&rest, 14.0, Normal).min(room);
    let name = theme::width(user, 14.0, Bold).min(room - facts);
    let user = across![8; avatar(user, FACE), ell(user, room - facts, 14.0, Bold)];
    across![0; user, ell(rest, room - name, 14.0, Normal).color(SUB)].into()
}

pub(super) fn detail<'a>(app: &'a App, route: &str) -> Option<(El<'a>, Option<El<'a>>)> {
    let key = app.route.as_str();
    let (songs, title, data) = app.songs_of(key)?;
    let size = art_px(app);
    let mut tools = Vec::with_capacity(3);
    let find_in = |hint| {
        let open = |m| tool_btn(icon(icon::SEARCH, 20.0), m).into();
        let narrow = app.main_w() < 500.0;
        let fixed = either(narrow, 260.0, either(app.main_w() < 600.0, 320.0, 432.0));
        let width = (app.main_w() - fixed).clamp(96.0, 220.0);
        find_box(app, hint, "plfind", width, open)
    };
    let tail = |d: f32| match d as u64 {
        0 => String::new(),
        s @ 3600.. => format!(", {} hr {} min", s / 3600, s % 3600 / 60),
        s @ 60.. => format!(", {} min {} sec", s / 60, s % 60),
        s => format!(", {s} sec"),
    };
    let count_tail = |n: u32, d: f32| format!("{DOT}{}{}", plural(n, "song"), tail(d));
    let (kind, art, meta, color, playable, count) = match route {
        "album" => {
            let (a, _) = data.downcast_ref::<AlbumPage>()?;
            let art = cover_r(app, &a.cover, LARGE, size, 4.0);
            let heart = star_btn(app, ALBUM, &a.id, a.starred, 32.0);
            tools.extend([heart, dots(key.into()), horizontal().into()]);
            let mut names: Vec<_> = a.artists.iter().map(|a| (&*a.id, &*a.name)).collect();
            if names.is_empty() {
                names.push((&a.artist_id, &a.artist));
            }
            let face = a.artists.first().map(|a| &*a.cover);
            let face = face.filter(|id| !id.is_empty()).unwrap_or(&a.artist_id);
            let face = (names.len() == 1).then(|| cover(app, face, FACE, true));
            let count = plural(a.song_count, "song");
            let rest = format!("{DOT}{}{count}{}", year(a), tail(a.duration));
            let info_w = app.main_w() - 3.0 * PAD - size;
            let meta_w = info_w - 2.0 - either(face.is_some(), FACE + 8.0, 0.0);
            let first = theme::width(names[0].1, 14.0, Bold).min(meta_w / 2.0);
            let names_w = (meta_w - theme::width(&rest, 14.0, Normal)).max(first);
            let mut room = names_w;
            let links = artist_links(names, DOT, &mut room, (14.0, Bold, TEXT));
            let lead = across![8; face, links.height(FACE).align_y(Center)];
            let rest = ell(rest, meta_w - names_w + room, 14.0, Normal).color(SUB);
            let (meta, color) = (across![0; lead, rest].into(), head_color(app, &a.cover));
            let kind = release_kind(a).0;
            (kind, art, meta, color, true, a.song_count as usize)
        }
        "playlist" => {
            let (p, list) = data.downcast_ref::<PlaylistPage>()?;
            let playable = !list.is_empty() || p.song_count > 0;
            let kind = either(p.public, "Public Playlist", "Private Playlist");
            let rest = (p.song_count > 0).then(|| count_tail(p.song_count, p.duration));
            let find = playable.then(|| find_in("Search in playlist"));
            tools.extend([dots(key.into()), horizontal().into(), find.into()]);
            let art = cover_r(app, &p.cover, LARGE, size, 4.0);
            let meta = owner_line(app, &p.owner, rest.unwrap_or_default());
            let color = head_color(app, &p.cover);
            (kind, art, meta, color, playable, p.song_count as usize)
        }
        "liked" => {
            let lib = data.downcast_ref::<Lib>()?;
            let (total, on) = (lib.songs.len(), !lib.songs.is_empty());
            let sum = || lib.songs.iter().map(|s| s.duration).sum();
            let dur = either(on, *lib.duration.get_or_init(sum), 0.0);
            let find = on.then(|| find_in("Search in Liked Songs"));
            tools.extend([horizontal().into(), find.into()]);
            let meta = owner_line(app, user(app), count_tail(total as u32, dur));
            ("Playlist", liked_art_r(size, 4.0), meta, LIKED, on, total)
        }
        "songs" => {
            const SORTS: [(&str, &str); 8] = pairs! {
                "name" => "Title", "artist" => "Artist", "album" => "Album",
                "newest" => "Recently added", "recent" => "Recently played",
                "frequent" => "Most played", "year" => "Year", "rating" => "Rating"
            };
            let page = data.downcast_ref::<SongsPage>();
            let total = page.map_or(songs.len(), |p| p.1);
            let (count, native) = (total.max(songs.len()), app.native());
            let rest = native.then(|| count_tail(count as u32, 0.0));
            let sort = native.then(|| {
                let saved = key.strip_prefix("songs:").unwrap_or("name");
                settings::choice_box(SORTS, saved, |sort| go("songs", sort), true)
            });
            tools.extend([horizontal().into(), sort.into()]);
            let art = art_r(size, icon(icon::MUSIC, 0.0).color(ACCENT), SONGS_BG, 4.0);
            let meta = owner_line(app, user(app), rest.unwrap_or_default());
            ("Library", art, meta, color!(0x1e6b52), total > 0, count)
        }
        _ => return None,
    };
    let head = (wrap(art, Mode::Glow(false)), kind, title, meta);
    let mut columns = columns(app, true, route != "album", songs.0, count);
    if route == "album" && columns.0[1] > 0.0 {
        let both = columns.0[0] + columns.0[1];
        let part = (app.main_w() - 2.0 * PAD - 80.0 - columns.0[3]) / 7.0;
        (columns.0[0], columns.0[1]) = (4.0 * part, both - 4.0 * part);
    }
    let (liked, own, edits) = (route == "liked", own_playlist(app), app.owns_playlist(key));
    let loaded = liked || app.pages.cache.contains_key(key);
    let is_new = edits && own.is_some_and(|(p, s)| s.is_empty() && p.song_count == 0);
    let tool = |glyph, label, on, message| {
        let label = container(across![8; icon(glyph, 16.0), bold(label, 14.0)]).center_y(32);
        let shades = either(on, [TEXT; 3], [0.1, 0.2, 0.2].map(tint));
        let style = theme::solid(shades, either(on, BG, TEXT));
        press(label, Padding::new(0.0).left(12).right(16), style, message)
    };
    let pl_tools = own.filter(|_| !is_new).map(|(playlist, _)| {
        let (adds, add) = (app.side() == panel::ADD, Message::Panel(panel::ADD));
        let add = edits.then(|| tool(icon::PLUS, "Add", adds, add));
        let edit = with(App::open_modal, (playlist.id.clone(), modal::EDIT));
        let edit = tool(icon::PENCIL, "Name & details", false, edit);
        row![add, edit].spacing(8).padding([6.0, PAD])
    });
    let table = (!songs.is_empty()).then(|| table_head(app, columns, 16.0));
    let none = (loaded && songs.is_empty() && !is_new).then(|| {
        if !liked || playable {
            return note("There are no songs to show.", 16.0, PAD);
        }
        let hint = "To save a song, click the plus icon.";
        empty_state(None, "Songs that you like show here", hint)
    });
    let find = own.filter(|_| edits && (loaded || is_new));
    let find = find.map(|(playlist, _)| -> El<'a> {
        let in_panel = app.side() == panel::ADD;
        if !is_new && (in_panel || app.search.songs.is_none()) {
            let open = (!in_panel).then_some(Message::Panel(panel::ADD));
            let more = btn(bold("Find more", 14.0), open);
            return container(more).padding([16.0, PAD]).into();
        }
        let title = bold("Find songs for your playlist", 24.0).width(Fill);
        let close =
            (!is_new).then(|| tool_btn(icon(icon::X, 24.0), act(|a| a.search.songs = None)));
        let field = song_finder(app, "plmore", 4.0).width(360);
        let width = (app.main_w() - 2.0 * PAD - 200.0) / 2.0;
        let empty = app.search.songs.as_deref().unwrap_or("").trim().is_empty();
        let rows = add_songs(app).take(either(empty, 0, 10)).map(|s| {
            let add = Message::AddToPlaylist(playlist.id.clone(), vec![s.id.clone()]);
            add_song_row(app, s, width, true, pill("Add", add))
        });
        let body = down![16; across![0; title, close], field.padding([10, 12]), column(rows)];
        body.padding([16.0, PAD]).into()
    });
    let album = data.downcast_ref::<AlbumPage>().filter(|_| loaded);
    let notes = album.map(|(a, _)| {
        let year = (a.year > 0).then(|| a.year.to_string());
        let day = Some(date(&a.release_date, true)).filter(|d| !d.is_empty());
        let label = (!a.labels.is_empty()).then(|| {
            let year = year.as_ref().map(|y| format!("{y} ")).unwrap_or_default();
            sub(format!("\u{2117} {year}{}", a.labels.join(", ")), 12.0)
        });
        let notes = down![2; day.or(year).map(|d| sub(d, 14.0)), label];
        let notes = notes.padding(Padding::from([0.0, PAD]).top(9));
        let page = app.data::<ArtistPage>(&format!("artist:{}", a.artist_id));
        let artist = page.map_or("", |(artist, _)| &*artist.name);
        let albums = page.into_iter().flat_map(|(_, albums)| albums);
        let more = albums.filter(|x| x.id != a.id).take(app.grid().0);
        let more = more.map(|x| {
            let year = either(x.year > 0, x.year.to_string(), String::new());
            album_card(app, x, year)
        });
        let all = Some(format!("discography:{}", a.artist_id));
        let more = shelf(app, format!("More by {artist}"), all, more);
        down![66; notes, more].padding(padding::bottom(PAD))
    });
    let body = down![0; pl_tools, table, track_rows(app, &songs, columns), none, find, notes];
    let cols = (!songs.is_empty()).then_some(columns);
    Some(page(app, head, (color, tools, playable), body.into(), cols))
}

pub(super) fn empty_state<'a>(g: Option<char>, t: &'a str, h: &'a str) -> El<'a> {
    let full = g.is_some();
    let style = theme::solid([TEXT, color!(0xf0f0f0), color!(0xb7b7b7)], BG);
    let label = either(full, "Find something to play", "Find songs");
    let find = press(bold(label, 16.0), [12, 32], style, nav("search"));
    let find = container(find).padding(padding::top(either(full, 32, 16)));
    let title = bold(t, either(full, 24.0, 32.0)).align_x(Center);
    let hint = either(full, sub(h, 16.0), txt(h, 16.0)).align_x(Center);
    let head = down![40; g.map(|g| icon(g, 32.0)), title].align_x(Center);
    let pad = either(full, [0, 22], [64, 64]);
    centered_state(down![8; head, hint, find], pad, full)
}
