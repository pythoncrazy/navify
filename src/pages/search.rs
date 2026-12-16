use iced::widget::column;

use super::*;

const KINDS: [&str; 4] = ["Artist", "Album", "Song", "Playlist"];
const ROUTES: [&str; 4] = ["artist", "album", "", "playlist"];
const WIDTH: f32 = 1152.0;

type Hit = (usize, usize);
type Lists<'a> = (&'a [Artist], &'a [Album], &'a [Song]);

pub(crate) fn matching_playlists<'a>(
    app: &'a App,
    find: &str,
) -> impl Iterator<Item = &'a Playlist> {
    let find = find.to_lowercase();
    let playlists = playlists(app).iter();
    playlists.filter(move |p| contains(&p.name, &find))
}

pub fn genre_cover<'a>(app: &'a App, name: &str) -> Option<&'a str> {
    let home = app.data::<Home>("home").into_iter().flatten();
    let saved = app.data::<Lib>("lib").map(|lib| &lib.albums);
    let all = app.catalog.as_ref().map(|catalog| &catalog.data.1);
    let mut albums = home.chain(saved).chain(all).flatten();
    let is_genre = |a: &&Album| a.genre_names().any(|g| g.eq_ignore_ascii_case(name));
    albums.find(is_genre).map(|a| &*a.cover)
}

fn genre_tile<'a>(app: &'a App, n: usize, name: &'a str, width: f32, height: f32) -> El<'a> {
    let label = bold(name, 24.0).wrapping(text::Wrapping::WordOrGlyph);
    let tile = button(label)
        .padding(Padding::new(16.0).right(76))
        .width(width)
        .height(height)
        .style(theme::btn([theme::hue(n); 3], [TEXT; 3], 8.0))
        .on_press(go("genre", name));
    let size = width * 0.45;
    let art = genre_cover(app, name);
    let art = art.and_then(|id| app.image(id, app.bucket(size.round())));
    let Some(art) = art else {
        return stack![container(tile).padding(12)].into();
    };
    let edge = border::rounded(12).color(theme::PANEL).width(4);
    let edge = container(Space::new())
        .width(width + 8.0)
        .height(height + 8.0)
        .style(move |_| container::Style::default().border(edge));
    let tile = container(turned(tile, art, size)).padding(12);
    stack![tile, container(edge).padding(8)].into()
}

fn browse(app: &App) -> Option<El<'_>> {
    let genres = app.data::<Vec<Genre>>("genres")?;
    let room = (app.main_w() - 24.0).min(WIDTH + 24.0);
    let columns = (room / 280.0).max(2.0) as usize;
    let width = room / columns as f32 - 24.0;
    let height = (width * 0.5625).round();
    let tiles = grid(app, genres.len(), columns, height + 24.0, 104.0, |n| {
        genre_tile(app, n, &genres[n].name, width, height)
    });
    let title = container(bold("Browse all", 24.0));
    let title = title.padding(Padding::new(PAD).top(67).bottom(8));
    let body = column![title, tiles].width(room + 24.0);
    Some(container(body).center_x(Fill).into())
}

pub struct Found<'a> {
    pub kind: usize,
    row: usize,
    pub cover: &'a str,
    pub name: &'a str,
    pub by: &'a str,
    id: &'a str,
    starred: bool,
    pub live: bool,
    pub open: Message,
    pub play: Message,
    menu: Message,
}

impl<'a> Found<'a> {
    fn new(app: &'a App, key: &str, lists: Lists<'a>, (kind, row): Hit) -> Self {
        let (artists, albums, songs) = lists;
        let (cover, name, by, id, starred): (_, _, _, &str, _) = match kind {
            ARTIST => {
                let a = &artists[row];
                (&a.cover, &*a.name, "", &a.id, a.starred)
            }
            ALBUM => {
                let a = &albums[row];
                (&a.cover, &*a.name, &*a.artist, &a.id, a.starred)
            }
            SONG => {
                let s = &songs[row];
                (&s.cover, &*s.title, &*s.artist, &s.id, s.starred)
            }
            _ => {
                let p = &playlists(app)[row];
                (&p.cover, &*p.name, &*p.owner, &p.id, false)
            }
        };
        let route = || format!("{}:{id}", ROUTES[kind]);
        let (live, play) = match kind {
            SONG => (
                app.current_song().is_some_and(|s| &*s.id == id),
                Message::PlayAt(key.into(), row),
            ),
            _ => (is_current(app, &route()), Message::PlayCtx(route(), 0)),
        };
        Self {
            kind,
            row,
            cover,
            name,
            by,
            id,
            starred,
            live,
            open: match kind {
                SONG => go("album", &songs[row].album_id),
                _ => go(ROUTES[kind], id),
            },
            play: if live { Message::Toggle } else { play },
            menu: match kind {
                ARTIST => open_menu(MenuKind::Artist(artists[row].clone())),
                ALBUM => open_menu(album_menu(&albums[row])),
                _ => Message::RowMenu(key.into(), row),
            },
        }
    }

    fn line(&self) -> String {
        match self.by {
            "" => KINDS[self.kind].into(),
            by => format!("{}{DOT}{by}", KINDS[self.kind]),
        }
    }

    fn save_btn(&self, app: &App) -> El<'a> {
        if self.kind == ARTIST {
            return follow_btn(app, self.id, self.starred);
        }
        let on = app.star_state(self.kind, self.id).unwrap_or(self.starred);
        heart_btn(self.kind, self.id, on, 16.0)
    }
}

fn top_result<'a>(app: &'a App, found: Found<'a>, width: f32) -> El<'a> {
    let name = ell(found.name, width - 324.0, 24.0, Bold);
    let lines = column![name, sub(found.line(), 14.0)].spacing(2);
    let tools = found.save_btn(app);
    let glyph = icon(play_icon(app, found.live), 19.0).color(BG);
    let play = theme::square(glyph.center(), 48.0)
        .style(theme::accent)
        .on_press(found.play);
    let line = row![
        cover(app, found.cover, 72.0, found.kind == ARTIST),
        lines.width(Fill),
        row![tools, grow(play, 1.0)].spacing(16).align_y(Center)
    ];
    let shades = [0.1, 0.2, 0.1].map(tint);
    let card = button(line.spacing(24).align_y(Center))
        .padding(16)
        .style(theme::btn(shades, [TEXT; 3], 6.0))
        .on_press(found.open);
    mouse_area(card).on_right_press(found.menu).into()
}

fn found_row<'a>(app: &'a App, n: usize, found: Found<'a>, width: f32) -> El<'a> {
    let text_width = (width - 128.0) * 30.0 / 37.0 - 76.0;
    let tag_id = format!("{}#m{n}", app.route);
    let hot = hovered(app, &tag_id);
    let is_artist = found.kind == ARTIST;
    let over = hot.then(|| {
        let glyph = icon(play_icon(app, found.live), 24.0).center();
        let play = btn(glyph, found.play.clone()).width(64).height(64);
        let radius = if is_artist { 32.0 } else { 4.0 };
        container(play).style(fill(BG.scale_alpha(0.5), radius))
    });
    let art = stack![cover(app, found.cover, 64.0, is_artist), over];
    let line = found.line();
    let lines = column![
        ell(found.name, text_width, 16.0, Medium),
        ell(line, text_width, 14.0, Normal).color(SUB)
    ];
    let lead = row![art, lines.spacing(2)].spacing(12).align_y(Center);
    let dots = hot.then(|| {
        let open = Message::MenuBelow(Box::new(found.menu.clone()), 9.0, 8.0);
        let dots = icon_btn(icon::DOTS, 16.0, open.clone());
        focusable(dots, Some(open), 16.0, None)
    });
    let tools = row![dots, found.save_btn(app)].spacing(8);
    let kind = tag(bold(KINDS[found.kind], 12.0), [5, 8]);
    let line = row![
        lead.width(FillPortion(30)),
        container(kind).width(FillPortion(7)),
        container(tools.align_y(Center)).align_right(80)
    ];
    let line = line.spacing(16).align_y(Center).height(80);
    let line = line.padding(Padding::new(8.0).left(12).right(4));
    let has_menu = match found.kind {
        SONG => {
            let selected = app.sel.as_ref().is_some_and(|s| s.0 == app.route);
            app.menu.is_some() && selected && app.picked.contains(&found.row)
        }
        kind => app.menu_on(&format!("{}:{}", ROUTES[kind], found.id)),
    };
    let wash = if hot || has_menu { 0.1 } else { 0.0 };
    let line = mouse_area(container(line).style(theme::wash(wash)))
        .on_right_press(found.menu)
        .on_double_click(found.play);
    let line = match found.kind {
        SONG => line,
        _ => line.on_press(found.open),
    };
    track_hover(line, tag_id, None).into()
}

pub(super) fn search<'a>(app: &'a App, find: &str) -> Option<El<'a>> {
    const TABS: [&str; 5] = ["All", "Songs", "Albums", "Artists", "Playlists"];
    if find.is_empty() {
        return browse(app);
    }
    let (artists, albums, songs) = app.data::<Trio>(&app.route)?;
    let playlists: Vec<_> = matching_playlists(app, find).collect();
    let only_playlists = artists.is_empty() && albums.is_empty() && songs.is_empty();
    if only_playlists && playlists.is_empty() {
        let title = format!("No results found for \u{201c}{find}\u{201d}");
        let hint = "Make sure that the spelling is correct. Use fewer words or different words.";
        let none = column![bold(title, 24.0), sub(hint, 16.0)].spacing(16);
        let none = container(none.align_x(Center)).center_x(Fill);
        return Some(none.padding(80).into());
    }
    let chips = TABS.iter().enumerate().map(|(n, label)| {
        let select = task(move |a| {
            a.search_tab = n;
            (a.sel, a.picked) = (None, Default::default());
            a.scrolls.remove(&a.route);
            a.scroll_to(0.0)
        });
        theme::chip_btn(label, app.search_tab == n, select)
    });
    let left = ((app.main_w() - WIDTH) / 2.0).max(PAD);
    let chips = container(Row::with_children(chips).spacing(8));
    let chips = chips.padding(Padding::new(16.0).left(left).right(PAD));
    let cards = |cards: El<'a>| -> El<'a> {
        let around = Padding::from([0, 12]).top(27);
        container(cards).padding(around).into()
    };
    let is_empty = match app.search_tab {
        0 => false,
        1 => songs.is_empty(),
        2 => albums.is_empty(),
        3 => artists.is_empty(),
        _ => playlists.is_empty(),
    };
    let body: El = match app.search_tab {
        _ if is_empty => {
            let none = sub("There are no results to show.", 16.0);
            container(none).padding([0.0, PAD]).into()
        }
        1 => {
            let columns = columns(app, true, false, songs.len());
            let rows = songs.iter().enumerate();
            let rows = rows.map(|(n, s)| track(app, s, n, &app.route, columns, false));
            let rows = container(Column::with_children(rows));
            column![table_head(app, columns, 16.0), rows.padding([0.0, PAD])].into()
        }
        2 => cards(card_grid(app, albums.len(), |n| {
            let album = &albums[n];
            let line = match album.year {
                0 => album.artist.to_string(),
                year => format!("{year}{DOT}{}", album.artist),
            };
            album_card(app, album, line)
        })),
        3 => cards(card_grid(app, artists.len(), |n| {
            artist_card(app, &artists[n])
        })),
        tab if tab == 4 || only_playlists => cards(card_grid(app, playlists.len(), |n| {
            playlist_card(app, playlists[n])
        })),
        _ => {
            let lists: Lists = (artists, albums, songs);
            let (top, mix) = search_hits(lists, find);
            let width = (app.main_w() - 2.0 * PAD).min(WIDTH);
            let found = |hit| Found::new(app, &app.route, lists, hit);
            let top = top.map(|hit| top_result(app, found(hit), width));
            let rows = mix.into_iter().enumerate();
            let rows = rows.map(|(n, hit)| found_row(app, n, found(hit), width));
            let body = column![top, Column::with_children(rows)].spacing(16);
            let around = Padding::new(PAD).top(0).left(left);
            container(body.width(width)).padding(around).into()
        }
    };
    Some(column![chips, body].width(Fill).into())
}

pub fn quick(app: &App) -> Vec<Found<'_>> {
    let find = app.quick.as_deref().unwrap_or("").trim();
    let key = format!("search:{find}");
    let mut lists: Lists = (&[], &[], &[]);
    let mut hits = Vec::new();
    if find.is_empty() {
        lists.1 = app.data::<Home>("home").map_or(&[], |home| &home[0]);
        hits.extend((0..lists.1.len()).map(|row| (ALBUM, row)));
    } else if let Some((artists, albums, songs)) = app.data::<Trio>(&key) {
        lists = (artists, albums, songs);
        let (top, mix) = search_hits(lists, find);
        let lower = find.to_lowercase();
        let playlists = playlists(app).iter().enumerate();
        let playlists = playlists.filter(|(_, p)| contains(&p.name, &lower));
        let playlists = playlists.take(3).map(|(row, _)| (PLAYLIST, row));
        hits.extend(top.into_iter().chain(playlists).chain(mix));
    }
    let found = hits
        .into_iter()
        .map(|hit| Found::new(app, &key, lists, hit));
    let mut found: Vec<_> = found.collect();
    found.sort_by_cached_key(|f| match_class(f.kind, f.name, find));
    found
}

fn match_class(kind: usize, name: &str, find: &str) -> u8 {
    let (name, find) = (crate::api::fold(name), crate::api::fold(find));
    let short = name.strip_prefix("the ").filter(|_| kind == ARTIST);
    let find = find.strip_prefix("the ").unwrap_or(&find);
    crate::api::rank(short.unwrap_or(&name), find).map_or(4, |class| class.min(4))
}

pub fn search_hits((artists, albums, songs): Lists, find: &str) -> (Option<Hit>, Vec<Hit>) {
    const ORDER: [(usize, std::ops::Range<usize>); 4] =
        [(SONG, 0..6), (ARTIST, 0..2), (ALBUM, 0..4), (SONG, 6..10)];
    let mut mix = Vec::new();
    for (kind, rows) in ORDER {
        for row in rows {
            let name = match kind {
                ARTIST => artists.get(row).map(|a| &*a.name),
                ALBUM => albums.get(row).map(|a| &*a.name),
                _ => songs.get(row).map(|s| &*s.title),
            };
            mix.extend(name.map(|name| (match_class(kind, name, find), (kind, row))));
        }
    }
    mix.sort_by_key(|(class, _)| *class);
    let order = |&&(class, (kind, _)): &&(u8, Hit)| match class {
        4.. => (class, 2 - kind),
        _ => (class, kind),
    };
    let top = mix.iter().min_by_key(order).map(|(_, hit)| *hit);
    let hits = mix.into_iter().map(|(_, hit)| hit);
    (top, hits.filter(|hit| Some(*hit) != top).collect())
}
