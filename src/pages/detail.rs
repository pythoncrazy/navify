use super::*;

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

pub fn hero_h(app: &App) -> f32 {
    art_px(app) + PAD + HEADER_TOP
}

pub fn sticky_steps(app: &App) -> [f32; 4] {
    if !matches!(
        route_kind(app),
        "album" | "playlist" | "liked" | "songs" | "artist" | "discography" | "profile"
    ) {
        return [f32::INFINITY; 4];
    }
    let (g, h, b, l) = (grid_y(app), hero_h(app), banner_h(app), list_y(app));
    [g - 120.0, h - 24.0, b - 24.0, l - HEAD - TITLE_BAR]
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
    let content = across![16; play, ell(title, app.main_w() - pad, 24.0, Bold)];
    let content = container(content).padding([0.0, PAD]).center_y(TITLE_BAR);
    let bar = container(centered(content.width(Fill)));
    bar.style(fill(theme::deep(c), 0.0)).into()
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
            let id = app.route.strip_prefix("playlist:");
            let id = id.filter(|id| app.playlist(id).is_some_and(|p| app.owns(p)));
            let edit = |content: El<'a>| {
                let Some(id) = id else { return content };
                let open = with(App::open_modal, (id.into(), modal::EDIT));
                let edit = mouse_area(content).on_press(open);
                edit.interaction(iced::mouse::Interaction::Pointer).into()
            };
            let info_w = app.main_w() - 3.0 * PAD - art_px(app);
            let tag = || container(txt(kind, 14.0)).padding(padding::left(2).bottom(6));
            let playlist = app.data::<PlaylistPage>(&app.route);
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
        let msg = Message::PlayFrom(app.route.clone(), 1, None);
        tip(tool_btn(icon(icon::SHUFFLE_BIG, 32.0), msg), "Shuffle", Top)
    });
    let bar = across![PAD; play, shuffle].extend(tools).push(view);
    let bar = bar.padding([0.0, PAD]).height(BAR);
    let [r, g, b] = [low.r, low.g, low.b].map(|part| part * 0.7 + 0.3 * theme::PANEL.r);
    let ([_, hero_end, banner_end, list], offset) = (sticky_steps(app), app.scroll().0);
    let sticky = (offset > either(has_banner, banner_end, hero_end)).then(|| {
        let plays = playable && (columns.is_some() || route_kind(app) == "artist");
        let bar = title_bar(app, plays.then_some(app.route.as_str()), title, color);
        let head = columns.filter(|_| offset > list).map(|c| {
            let head = centered(table_head(app, c, 0.0));
            container(head).style(fill(color!(0x181818), 0.0))
        });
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
    let (kind, art, meta, color, playable, count) = match route {
        "album" => {
            let (a, _) = data.downcast_ref::<AlbumPage>()?;
            let art = cover_r(app, &a.cover, LARGE, size, 4.0);
            let heart = heart_btn(app, ALBUM, &a.id, a.starred, 32.0);
            tools.extend([heart, dots(format!("album:{}", a.id)), horizontal().into()]);
            let mut names: Vec<_> = a.artists.iter().map(|a| (&*a.id, &*a.name)).collect();
            if names.is_empty() {
                names.push((&a.artist_id, &a.artist));
            }
            let face = a.artists.first().map(|a| &*a.cover);
            let face = face.filter(|id| !id.is_empty()).unwrap_or(&a.artist_id);
            let face = (names.len() == 1).then(|| cover(app, face, FACE, true));
            let count = plural(a.song_count, "song");
            let rest = format!("{DOT}{}{count}, {}", year(a), fmt_long(a.duration));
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
            let count = plural(p.song_count, "song");
            let rest = format!("{DOT}{count}, {}", fmt_long(p.duration));
            let rest = either(p.song_count > 0, rest, String::new());
            let find = playable.then(|| {
                let open = |m| tool_btn(icon(icon::SEARCH, 20.0), m).into();
                find_box(app, "Search in playlist", "plfind", 220.0, open)
            });
            let menu = dots(format!("playlist:{}", p.id));
            tools.extend([menu, horizontal().into(), find.into()]);
            let art = cover_r(app, &p.cover, LARGE, size, 4.0);
            let (meta, color) = (owner_line(app, &p.owner, rest), head_color(app, &p.cover));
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
            let (meta, on) = (owner_line(app, user(app), rest), !songs.is_empty());
            ("Playlist", liked_art_r(size, 4.0), meta, LIKED, on, 0)
        }
        "songs" => {
            const SORTS: [(&str, &str); 8] = pairs! {
                "name" => "Title", "artist" => "Artist", "album" => "Album",
                "newest" => "Recently added", "recent" => "Recently played",
                "frequent" => "Most played", "year" => "Year", "rating" => "Rating"
            };
            let page = data.downcast_ref::<SongsPage>();
            let total = page.map_or(songs.len(), |p| p.1);
            let count = total.max(songs.len());
            let native = app.session.as_ref().is_some_and(|s| s.server.native);
            let rest = native.then(|| format!("{DOT}{}", plural(count as u32, "song")));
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
    let head = (wrap(art, Mode::Glow), kind, title, meta);
    let mut columns = columns(app, true, route != "album", songs.0, count);
    if route == "album" && columns.0[1] > 0.0 {
        let both = columns.0[0] + columns.0[1];
        let part = (app.main_w() - 2.0 * PAD - 80.0 - columns.0[3]) / 7.0;
        (columns.0[0], columns.0[1]) = (4.0 * part, both - 4.0 * part);
    }
    let (liked, own) = (route == "liked", own_playlist(app));
    let edits = app.owns_playlist(key);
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
    let table = (!is_new && !(liked && songs.is_empty())).then(|| table_head(app, columns, 16.0));
    let none = (loaded && songs.is_empty() && !is_new).then(|| {
        if !liked {
            return note("There are no songs to show.", 16.0, PAD);
        }
        let title = bold("Songs that you like show here", 32.0);
        let hint = txt("To save a song, click the plus icon.", 16.0);
        empty_state(None, title, hint, "Find songs")
    });
    let find = own.filter(|_| edits && (loaded || is_new)).map(|(playlist, _)| -> El<'a> {
        let in_panel = app.side() == panel::ADD;
        if !is_new && (in_panel || app.search.songs.is_none()) {
            let open = (!in_panel).then_some(Message::Panel(panel::ADD));
            let more = press(bold("Find more", 14.0), 0, theme::link(TEXT), open);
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
        let body = down![16; across![0; title, close], field.padding([10, 12]), Column::with_children(rows)];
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
        let notes = down![2; day.or(year).map(|d| sub(d, 14.0)), label]
            .padding(Padding::from([0.0, PAD]).top(9));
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

pub(super) fn empty_state<'a>(g: Option<char>, t: Text<'a>, h: Text<'a>, find: &'a str) -> El<'a> {
    let full = g.is_some();
    let style = theme::solid([TEXT, color!(0xf0f0f0), color!(0xb7b7b7)], BG);
    let open = Message::Nav("search".into());
    let find = press(bold(find, 16.0), [12, 32], style, open);
    let find = container(find).padding(padding::top(either(full, 32, 16)));
    let head = down![40; g.map(|g| icon(g, 32.0)), t].align_x(Center);
    let pad = either(full, [0, 22], [64, 64]);
    centered_state(down![8; head, h.align_x(Center), find], pad, full)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Server, Session};
    use iced::advanced::renderer::{Headless, Style};
    use iced::mouse::Cursor;
    use iced::{Size, Theme};
    use iced_test::runtime::user_interface::{Cache, UserInterface};

    fn sim<'a>(size: (f32, f32), content: impl Into<El<'a>>) -> iced_test::Simulator<'a, Message> {
        let settings = iced::Settings {
            fonts: theme::FONTS.into_iter().map(Into::into).collect(),
            default_font: theme::figtree(Normal),
            ..Default::default()
        };
        iced_test::Simulator::with_size(settings, size, content)
    }

    fn render<'a>(size: (u32, u32), content: impl Into<El<'a>>) -> Vec<u8> {
        let _ = sim((size.0 as f32, size.1 as f32), Space::new());
        let mut r = iced::futures::executor::block_on(iced::Renderer::new(
            theme::figtree(Normal),
            16.into(),
            Some("tiny-skia"),
        ))
        .expect("tiny-skia");
        let logical = Size::new(size.0 as f32, size.1 as f32);
        let mut ui = UserInterface::build(content, logical, Cache::default(), &mut r);
        ui.draw(&mut r, &Theme::Dark, &Style::default(), Cursor::Unavailable);
        r.screenshot(Size::new(size.0, size.1), 1.0, theme::PANEL)
    }

    fn logged_in(w: f32, h: f32) -> App {
        let mut app = App::default();
        let server = Server {
            id: "x".into(),
            url: "http://127.0.0.1:9".into(),
            user: "u".into(),
            ..Default::default()
        };
        app.session = Some(Session::new(server));
        app.cfg.settings.window = (w, h);
        app
    }

    fn sample_song(id: &str, disc: u32, explicit: bool) -> Song {
        Song {
            id: id.into(),
            title: "BURN".into(),
            artist: "Ye".into(),
            album: "Vultures".into(),
            duration: 180.0,
            disc,
            track: 1,
            explicit,
            ..Default::default()
        }
    }

    #[test]
    fn playlist_pills_and_sticky_header_match_spotify_pixels() {
        let mut app = logged_in(2209.0, 1093.0);
        let pl = Playlist {
            id: "p".into(),
            name: "Mix".into(),
            owner: "u".into(),
            song_count: 2,
            duration: 360.0,
            ..Default::default()
        };
        let songs = vec![sample_song("a", 1, false), sample_song("b", 1, false)];
        app.pages.put(
            "lib".into(),
            Arc::new(Lib {
                playlists: vec![pl.clone()],
                ..Default::default()
            }),
        );
        app.pages.put("playlist:p".into(), Arc::new((pl, songs)));
        app.route = "playlist:p".into();

        let (add, edit) = {
            let mut ui = sim((2209.0, 1093.0), crate::view::view(&app));
            (
                ui.find("Add").expect("add pill").bounds(),
                ui.find("Name & details").expect("edit pill").bounds(),
            )
        };
        assert_eq!(add.y, edit.y);

        let rgba = render((2209, 1093), crate::view::view(&app));
        let px = |x: usize, y: usize| &rgba[(y * 2209 + x) * 4..][..3];
        let pill_x = add.x.round() as usize;
        let pill_rows: Vec<_> = (496..540).filter(|&y| px(pill_x, y)[0] > 0x20).collect();
        assert_eq!(
            (pill_rows[0], pill_rows.len()),
            (502, 32),
            "pill rows: {pill_rows:?}"
        );
        let rule_x = (add.x + 250.0) as usize;
        let rule_rows: Vec<_> = (572..584)
            .filter(|&y| px(rule_x, y) != [0x12, 0x12, 0x12])
            .collect();
        assert_eq!(rule_rows, vec![577], "rule rows: {rule_rows:?}");

        let _ = app.scrolled(600.0, 900.0);
        let sticky_rgba = render((2209, 1093), crate::view::view(&app));
        let spx = |x: usize, y: usize| &sticky_rgba[(y * 2209 + x) * 4..][..3];
        assert_eq!(spx(rule_x, 64 + 64 + 10), &[0x18, 0x18, 0x18]);
    }

    #[test]
    fn detail_headers_artist_glow_and_track_rows_match_spec() {
        let mut app = logged_in(1400.0, 900.0);
        let artist = Artist {
            id: "ar".into(),
            name: "Ye".into(),
            album_count: 1,
            song_count: 2,
            ..Default::default()
        };
        let album = Album {
            id: "al".into(),
            name: "Vultures".into(),
            artist: "Ye".into(),
            artist_id: "ar".into(),
            song_count: 2,
            duration: 360.0,
            ..Default::default()
        };
        let songs = vec![sample_song("a", 1, true), sample_song("b", 2, false)];
        let cols = columns(&app, true, false, &songs, 2);
        app.pages
            .put("artist:ar".into(), Arc::new((artist, vec![album.clone()])));
        app.pages.put("top:ar".into(), Arc::new(songs.clone()));
        app.pages
            .put("album:al".into(), Arc::new((album, songs.clone())));
        app.cfg.settings.banners = false;
        app.route = "artist:ar".into();

        let ar_rgba = render((1400, 900), crate::view::view(&app));
        let apx = |x: usize, y: usize| ar_rgba[(y * 1400 + x) * 4];
        {
            let mut ui = sim((1400.0, 900.0), crate::view::view(&app));
            let ye = ui.find("Ye").expect("artist title").bounds();
            let face_cx = (ye.x - 130.0) as usize;
            let face_below = (64.0 + 72.0 + art_px(&app) + 8.0) as usize;
            assert!(
                apx(face_cx, face_below) < apx(face_cx + 300, face_below),
                "artist avatar shadow missing"
            );
            let burn = ui.find("BURN").expect("track title").bounds();
            let badge = ui.find("E").expect("explicit badge").bounds();
            assert!(badge.y >= burn.y + burn.height + 1.5, "{burn:?} {badge:?}");
        }

        {
            let row = track(&app, &songs[1], (1, 2), "artist:ar", cols);
            let mut ui = sim((1000.0, 56.0), row);
            let title = ui.find("BURN").expect("single-line title").bounds();
            assert!((title.center_y() - 28.0).abs() < 0.5, "{title:?}");
        }

        app.route = "album:al".into();
        app.hover = Some("album:al#0".into());
        {
            let mut ui = sim((1400.0, 900.0), crate::view::view(&app));
            let disc = ui.find("Disc 1").expect("disc header").bounds();
            assert!(disc.height < 19.0, "disc label too tall: {disc:?}");
        }
        {
            let row = track(&app, &songs[0], (0, 1), "album:al", cols);
            let mut ui = sim((1000.0, 56.0), row);
            let play = ui.find(icon::PLAY.to_string()).expect("row play").bounds();
            assert!(play.height < 19.0, "row play too tall: {play:?}");
            assert!(ui.find(icon::DOTS.to_string()).is_ok(), "row DOTS missing");
        }

        let liked_rgba = render((240, 240), liked_art_r(232.0, 4.0));
        let lpx = |x: usize, y: usize| &liked_rgba[(y * 240 + x) * 4..][..3];
        assert_eq!(lpx(0, 0), &[0x12, 0x12, 0x12]);
        assert_ne!(lpx(2, 1), &[0x12, 0x12, 0x12]);

        app.route = "discography:ar:all".into();
        app.cfg.settings.disc_grid = false;
        let disc_rgba = render((1400, 900), crate::view::view(&app));
        let dpx = |x: usize, y: usize| &disc_rgba[(y * 1400 + x) * 4..][..3];
        let mut ui = sim((1400.0, 900.0), crate::view::view(&app));
        let name = ui.find("Vultures").expect("discography album").bounds();
        let art_x = (name.x - PAD - 136.0).round() as usize;
        let art_y = name.y.round() as usize;
        assert_eq!(dpx(art_x, art_y), &[0x12, 0x12, 0x12]);
        assert_eq!(dpx(art_x + 2, art_y + 1), &[0x1f, 0x1f, 0x1f]);
    }
}
