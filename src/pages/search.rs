use super::*;

const KINDS: [&str; 4] = ["Artist", "Album", "Song", "Playlist"];
const ROUTES: [&str; 4] = ["artist", "album", "", "playlist"];
const WIDTH: f32 = 1152.0;

type Hit = (usize, usize);
type Lists<'a> = (&'a [Artist], &'a [Album], &'a [Song]);

pub(super) fn matching_playlists<'a>(app: &'a App, find: &str) -> Vec<&'a Playlist> {
    let find = crate::api::fold(find);
    let matches = |p: &&Playlist| crate::api::fold(&p.name).contains(&find);
    playlists(app).iter().filter(matches).collect()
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
    let style = theme::btn([theme::hue(n); 3], [TEXT; 3], 8.0);
    let around = Padding::new(16.0).right(76);
    let tile = press(label, around, style, go("genre", name));
    let tile = tile.width(width).height(height);
    let size = width * 0.45;
    let art = genre_cover(app, name);
    let Some(art) = art.and_then(|id| app.image(id, app.bucket(size.round()))) else {
        return stack![container(tile).padding(12)].into();
    };
    let edge = border::rounded(12).color(theme::PANEL).width(4);
    let style = container::Style::default().border(edge);
    let edge = Space::new().width(width + 8.0).height(height + 8.0);
    let edge = container(container(edge).style(move |_| style)).padding(8);
    let tile = container(wrap(tile, Mode::Turned(art, size)));
    stack![tile.padding(12), edge].into()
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
    let title = container(bold("Browse all", 24.0)).padding(Padding::new(PAD).top(67).bottom(8));
    let body = container(down![0; title, tiles].width(room + 24.0));
    Some(body.center_x(Fill).into())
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
        let (live, play, open, menu) = if kind == SONG {
            let live = app.current_song().is_some_and(|s| &*s.id == id);
            let open = go("album", &songs[row].album_id);
            let menu = Message::RowMenu(key.into(), row);
            (live, Message::PlayAt(key.into(), row), open, menu)
        } else {
            let route = format!("{}:{id}", ROUTES[kind]);
            let (live, menu) = (is_current(app, &route), Message::LibraryMenu(route.clone()));
            (
                live,
                Message::PlayPage(route, 0),
                go(ROUTES[kind], id),
                menu,
            )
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
            open,
            play: either(live, Message::Toggle, play),
            menu,
        }
    }
    fn line(&self) -> String {
        let dot = either(self.by.is_empty(), "", DOT);
        format!("{}{dot}{}", KINDS[self.kind], self.by)
    }
}

fn top_result<'a>(app: &'a App, found: Found<'a>, width: f32) -> El<'a> {
    let lines = down![2; ell(found.name, width - 324.0, 24.0, Bold), sub(found.line(), 14.0)];
    let glyph = icon(play_icon(app, found.live), 19.0).color(BG).center();
    let play = square(glyph, 48.0, theme::accent(1.0), found.play.clone());
    let heart = heart_btn(app, found.kind, found.id, found.starred, 16.0);
    let tools = across![16; heart, grow(play, 1.0)];
    let art = cover(app, found.cover, 72.0, found.kind == ARTIST);
    let line = across![24; art, lines.width(Fill), tools];
    let style = theme::btn([0.1, 0.2, 0.1].map(tint), [TEXT; 3], 6.0);
    let card = press(line, 16, style, found.open);
    mouse_area(card).on_right_press(found.menu).into()
}

fn found_row<'a>(app: &'a App, n: usize, found: Found<'a>, width: f32) -> El<'a> {
    let text_width = (width - 128.0) * 30.0 / 37.0 - 76.0;
    let tag_id = format!("{}#m{n}", app.route);
    let hot = hovered(app, &tag_id);
    let is_artist = found.kind == ARTIST;
    let glyph = icon(play_icon(app, found.live), 24.0);
    let radius = either(is_artist, 32.0, 4.0);
    let over = hot.then(|| shade(glyph, 64.0, radius, found.play.clone()));
    let name = ell(found.name, text_width, 16.0, Medium);
    let lines = down![2; name, ell(found.line(), text_width, 14.0, Normal).color(SUB)];
    let lead = across![12; stack![cover(app, found.cover, 64.0, is_artist), over], lines];
    let dots = hot.then(|| {
        let open = Message::MenuBelow(Box::new(found.menu.clone()), 9.0, 8.0);
        focus_btn(icon_btn(icon::DOTS, 16.0, open.clone()), open, 16.0)
    });
    let heart = heart_btn(app, found.kind, found.id, found.starred, 16.0);
    let tools = container(across![8; dots, heart]).align_right(80);
    let kind = container(tag(bold(KINDS[found.kind], 12.0), [5, 8])).width(FillPortion(7));
    let line = across![16; lead.width(FillPortion(30)), kind, tools].height(80);
    let line = line.padding(Padding::new(8.0).left(12).right(4));
    let is_song = found.kind == SONG;
    let selected = app.selection.as_ref().is_some_and(|s| s.0 == app.route);
    let has_menu = match is_song {
        true => app.menu.is_some() && selected && app.picked.contains(&found.row),
        false => app.menu_on(&format!("{}:{}", ROUTES[found.kind], found.id)),
    };
    let line = container(line).style(theme::wash(either(hot || has_menu, 0.1, 0.0)));
    let mut line = mouse_area(line).on_right_press(found.menu);
    if !is_song {
        line = line.on_press(found.open);
    }
    track_hover(line.on_double_click(found.play), tag_id).into()
}

pub fn no_results<'a>(find: &str) -> El<'a> {
    let title = format!("No results found for \u{201c}{find}\u{201d}");
    let hint = "Make sure that the spelling is correct. Use fewer words or different words.";
    let none = down![16; bold(title, 24.0).align_x(Center), sub(hint, 16.0)];
    let none = container(none.align_x(Center)).center_x(Fill);
    none.padding(80).into()
}

pub(super) fn search<'a>(app: &'a App, find: &str) -> Option<El<'a>> {
    const TABS: [&str; 6] = ["All", "Songs", "Albums", "Artists", "Playlists", "Lyrics"];
    if find.is_empty() {
        return browse(app);
    }
    let (artists, albums, songs) = app.data::<Trio>(&app.route)?;
    let playlists = matching_playlists(app, find);
    let only_playlists = artists.is_empty() && albums.is_empty() && songs.is_empty();
    let nothing = only_playlists && playlists.is_empty();
    if nothing && !app.cfg.settings.lyrics_search {
        return Some(no_results(find));
    }
    let tabs = &TABS[..either(app.cfg.settings.lyrics_search, 6, 5)];
    let chips = tabs.iter().enumerate().map(|(n, label)| {
        let select = task(move |a| a.show_tab(n));
        theme::chip_btn(label, app.search_tab == n, select)
    });
    let left = ((app.main_w() - WIDTH) / 2.0).max(PAD);
    let chips = Row::with_children(chips).spacing(8);
    let chips = chips.padding(Padding::new(16.0).left(left).right(PAD));
    let cards = |count, card: &dyn Fn(usize) -> El<'a>| -> El<'a> {
        let cards = container(card_grid(app, count, card));
        cards.padding(Padding::from([0, 12]).top(27)).into()
    };
    let none = |label: &'a str| note(label, 16.0, [0.0, PAD]);
    let counts = [1, songs.len(), albums.len(), artists.len(), playlists.len()];
    let words = format!("words:{find}");
    let body: El = match app.search_tab {
        5 => match app.data::<LyricHits>(&words) {
            Some((_, found, shown)) if !found.is_empty() => {
                let columns = columns(app, true, false, found.len());
                let left = 32.0 + columns.number + either(app.row_h() < COMPACT_ROW, 0.0, 52.0);
                let word = |(word, hit): &(String, bool)| {
                    let font = theme::figtree(either(*hit, Medium, Normal));
                    let word = span::<(), _>(format!("{word} ")).font(font);
                    word.color(either(*hit, TEXT, SUB))
                };
                let rows = found.iter().zip(shown).enumerate();
                let rows = rows.map(|(n, (song, (_, _, line)))| {
                    let lyric = rich_text(line.iter().map(word).collect::<Vec<_>>());
                    let lyric = container(lyric.size(14).line_height(1.4));
                    let key = words.clone();
                    let jump = task(move |a| a.play_line(&key, n, true));
                    let lyrics = format!("lyrics:{}", song.id);
                    let load = task(move |a| a.request(&lyrics, 0));
                    let lyric = mouse_area(lyric).on_press(jump).on_enter(load);
                    let lyric = lyric.interaction(iced::mouse::Interaction::Pointer);
                    let lyric = container(lyric).padding(padding::left(left).right(18).bottom(10));
                    down![0; track(app, song, n, &words, columns), lyric].into()
                });
                let rows = Column::with_children(rows).padding([0.0, PAD]);
                down![0; table_head(app, columns, 16.0), rows].into()
            }
            Some(_) => none("No lyrics contain these words."),
            None => none(&app.lyrics.0),
        },
        0 if nothing => no_results(find),
        tab if counts[tab.min(4)] == 0 => none("There are no results to show."),
        1 => {
            let columns = columns(app, true, false, songs.len());
            let rows = song_rows(app, songs, columns).padding([0.0, PAD]);
            down![0; table_head(app, columns, 16.0), rows].into()
        }
        2 => cards(albums.len(), &|n| {
            let album = &albums[n];
            album_card(app, album, year(album) + &album.artist)
        }),
        3 => cards(artists.len(), &|n| artist_card(app, &artists[n])),
        tab if tab == 4 || only_playlists => {
            cards(playlists.len(), &|n| playlist_card(app, playlists[n]))
        }
        _ => {
            let lists: Lists = (artists, albums, songs);
            let (top, mix) = search_hits(lists, find);
            let width = (app.main_w() - 2.0 * PAD).min(WIDTH);
            let found = |hit| Found::new(app, &app.route, lists, hit);
            let top = top.map(|hit| top_result(app, found(hit), width));
            let rows = mix.into_iter().enumerate();
            let rows = rows.map(|(n, hit)| found_row(app, n, found(hit), width));
            container(container(down![16; top, Column::with_children(rows)]).width(width))
                .padding(Padding::new(PAD).top(0).left(left))
                .into()
        }
    };
    Some(down![0; chips, body].width(Fill).into())
}

pub fn quick(app: &App) -> Vec<Found<'_>> {
    let find = app.quick_text.as_deref().unwrap_or("").trim();
    let key = format!("search:{find}");
    let mut lists: Lists = (&[], &[], &[]);
    let mut hits = Vec::new();
    if find.is_empty() {
        lists.1 = app.data::<Home>("home").map_or(&[], |home| &home[0]);
        hits.extend((0..lists.1.len()).map(|row| (ALBUM, row)));
    } else if let Some((artists, albums, songs)) = app.data::<Trio>(&key) {
        lists = (artists, albums, songs);
        let (top, mix) = search_hits(lists, find);
        let folded = crate::api::fold(find);
        let playlists = playlists(app).iter().enumerate();
        let playlists = playlists.filter(|(_, p)| crate::api::fold(&p.name).contains(&folded));
        let playlists = playlists.take(3).map(|(row, _)| (PLAYLIST, row));
        hits.extend(top.into_iter().chain(playlists).chain(mix));
    }
    let found = |hit| Found::new(app, &key, lists, hit);
    let mut found: Vec<_> = hits.into_iter().map(found).collect();
    found.sort_by_cached_key(|f| match_class(f.kind, f.name, find));
    found
}

fn match_class(kind: usize, name: &str, find: &str) -> u8 {
    let (name, find) = (crate::api::fold(name), crate::api::fold(find));
    let short = |text: &str| -> String {
        let artist = text.strip_prefix("the ").filter(|_| kind == ARTIST);
        artist.unwrap_or(text).into()
    };
    crate::api::rank(&short(&name), &short(&find)).map_or(4, |class| class.min(4))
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
    let order = |&&(class, (kind, _)): &&(u8, Hit)| (class, either(class > 3, SONG - kind, kind));
    let top = mix.iter().min_by_key(order).map(|(_, hit)| *hit);
    let hits = mix.into_iter().map(|(_, hit)| hit);
    (top, hits.filter(|hit| Some(*hit) != top).collect())
}
