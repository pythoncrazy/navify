use super::*;

const KINDS: [&str; 4] = ["Artist", "Album", "Song", "Playlist"];
const ROUTES: [&str; 4] = ["artist", "album", "", "playlist"];
const WIDTH: f32 = 1152.0;
pub(super) const CARDS_TOP: f32 = 27.0;
const TABS: [&str; 6] = ["All", "Songs", "Albums", "Artists", "Playlists", "Lyrics"];
const ALBUMS_TAB: usize = 2;
const ARTISTS_TAB: usize = 3;
const PLAYLISTS_TAB: usize = 4;
pub const LYRIC_ROW: &str = "lyric row";

type Hit = (usize, usize);
type Lists<'a> = (&'a [Artist], &'a [Album], &'a [Song]);
type Match<'a> = (usize, &'a Playlist);

pub(super) fn matching_playlists<'a>(app: &'a App, find: &str) -> Vec<Match<'a>> {
    let find = crate::api::fold(find);
    let matches = |(_, p): &(usize, &Playlist)| crate::api::fold(&p.name).contains(&find);
    playlists(app).iter().enumerate().filter(matches).collect()
}

pub fn genre_cover<'a>(app: &'a App, name: &str) -> Option<&'a str> {
    let home = app.data::<Home>("home").into_iter().flatten();
    let saved = app.data::<Lib>("lib").map(|lib| &lib.albums);
    let all = app.catalog.as_ref().map(|catalog| &catalog.data.1);
    let mut albums = home.chain(saved).chain(all).flatten();
    let is_genre = |a: &&Album| a.genre_names().any(|g| g.eq_ignore_ascii_case(name));
    albums.find(is_genre).map(|a| &*a.cover)
}

fn genre_tile<'a>(
    app: &'a App,
    n: usize,
    name: &'a str,
    art: Option<&'a str>,
    width: f32,
    height: f32,
) -> El<'a> {
    let label = bold(name, 24.0).wrapping(text::Wrapping::WordOrGlyph);
    let style = theme::btn([theme::hue(n); 3], [TEXT; 3], 8.0);
    let around = Padding::new(16.0).right(76);
    let tile = press(label, around, style, go("genre", name));
    let tile = tile.width(width).height(height);
    let size = width * 0.45;
    let Some(art) = art.and_then(|id| app.image(id, app.bucket(size.round()))) else {
        return stack![container(tile).padding(12)].into();
    };
    let outline = border::rounded(12).color(theme::PANEL).width(4);
    let outline = container::Style::default().border(outline);
    let edge = Space::new().width(width + 8.0).height(height + 8.0);
    let edge = container(container(edge).style(move |_| outline)).padding(8);
    let tile = container(wrap(tile, Mode::Turned(art, size)));
    stack![tile.padding(12), edge].into()
}

fn browse(app: &App) -> Option<El<'_>> {
    let genres = app.data::<Vec<Genre>>("genres")?;
    let room = (app.main_w() - 24.0).min(WIDTH + 24.0);
    let columns = (room / 280.0).max(2.0) as usize;
    let width = room / columns as f32 - 24.0;
    let height = (width * 0.5625).round();
    let step = height + 24.0;
    let (top, view_h) = app.list_window(104.0);
    let first = ((top / step).floor().max(0.0) as usize) * columns;
    let last = ((((top + view_h) / step).ceil().max(0.0) as usize) * columns).min(genres.len());
    let mut covers: std::collections::HashMap<String, Option<&str>> = genres[first.min(last)..last]
        .iter()
        .map(|g| (g.name.to_ascii_lowercase(), None))
        .collect();
    let mut left = covers.len();
    let home = app.data::<Home>("home").into_iter().flatten();
    let saved = app.data::<Lib>("lib").map(|lib| &lib.albums);
    let all = app.catalog.as_ref().map(|catalog| &catalog.data.1);
    for album in home.chain(saved).chain(all).flatten() {
        if left == 0 {
            break;
        }
        for genre in album.genre_names() {
            if let Some(slot) = covers.get_mut(&genre.to_ascii_lowercase())
                && slot.is_none()
            {
                *slot = Some(&*album.cover);
                left -= 1;
            }
        }
    }
    let tiles = grid(app, genres.len(), columns, step, 104.0, |n| {
        let name = &genres[n].name;
        let art = covers.get(&name.to_ascii_lowercase()).copied().flatten();
        genre_tile(app, n, name, art, width, height)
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
    pub id: &'a str,
    starred: bool,
    pub live: bool,
    pub open: Message,
    pub play: Message,
    menu: Message,
}

impl<'a> Found<'a> {
    fn new(app: &'a App, key: &str, (artists, albums, songs): Lists<'a>, (kind, row): Hit) -> Self {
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
            let live = is_current(app, &route);
            let open = (!id.is_empty()).then(|| Message::Nav(route.clone()));
            let open = open.unwrap_or(Message::Noop);
            let menu = Message::LibraryMenu(route.clone());
            (live, Message::PlayPage(route, 0), open, menu)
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
    fn heart(&self, app: &App, always: bool) -> Option<El<'a>> {
        if self.kind == PLAYLIST {
            return None;
        }
        let on = app.star_state(self.kind, self.id).unwrap_or(self.starred);
        (always || on || self.kind == ARTIST)
            .then(|| heart_btn(app, self.kind, self.id, self.starred, 16.0))
    }
    fn line(&self) -> String {
        let dot = either(self.by.is_empty(), "", DOT);
        format!("{}{dot}{}", KINDS[self.kind], self.by)
    }
}

fn top_result<'a>(app: &'a App, found: Found<'a>, width: f32) -> El<'a> {
    let [edge, art, gap, play, tool] = [16.0, 72.0, 24.0, 48.0, 32.0];
    let heart_w = match found.kind {
        ARTIST => theme::width("Following", 14.0, Bold) + 2.0 * theme::PILL_X + edge,
        PLAYLIST => 0.0,
        _ => tool + edge,
    };
    let room = width - 2.0 * edge - art - 2.0 * gap - play - heart_w;
    let line = ell(found.line(), room, 14.0, Normal).color(SUB);
    let lines = down![2; ell(found.name, room, 24.0, Bold), line];
    let glyph = icon(play_icon(app, found.live), 19.0).color(BG).center();
    let heart = found.heart(app, true);
    let play = square(glyph, play, theme::accent(1.0), found.play);
    let tools = across![edge; heart, grow(play, 1.0)];
    let art = cover(app, found.cover, art, found.kind == ARTIST);
    let line = across![gap; art, lines.width(Fill), tools];
    let style = theme::btn([0.1, 0.2, 0.1].map(tint), [TEXT; 3], 6.0);
    let card = press(line, edge, style, found.open);
    mouse_area(card).on_right_press(found.menu).into()
}

fn found_row<'a>(app: &'a App, n: usize, found: Found<'a>, width: f32) -> El<'a> {
    let tools_w = 40.0 + theme::width("Following", 14.0, Bold) + 2.0 * theme::PILL_X;
    let kind_w =
        ((width - 48.0 - tools_w) * 7.0 / 37.0).max(theme::width("Playlist", 12.0, Bold) + 16.0);
    let text_width = width - 48.0 - tools_w - kind_w - 76.0;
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
        focus_btn(icon_btn(icon::DOTS, 16.0, None), open, 16.0)
    });
    let tools = container(across![8; dots, found.heart(app, hot)]).align_right(tools_w);
    let kind = container(tag(bold(KINDS[found.kind], 12.0), [5, 8])).width(kind_w);
    let line = across![16; lead.width(Fill), kind, tools].height(80);
    let line = line.padding(Padding::new(8.0).left(12).right(4));
    let is_song = found.kind == SONG;
    let selected = app.selection.is_in(&app.route);
    let has_menu = match is_song {
        true => app.menu.is_some() && selected && app.selection.rows.contains(&found.row),
        false => matches!(&found.menu, Message::LibraryMenu(route) if app.menu_on(route)),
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

fn lyric_results<'a>(app: &'a App, words: &str) -> El<'a> {
    let (found, shown) = match app.data::<LyricHits>(words) {
        Some((found, shown)) if !found.is_empty() => (found, shown),
        Some(_) => return note("No lyrics contain these words.", 16.0, [0.0, PAD]),
        None => return note(&app.lyrics.status, 16.0, [0.0, PAD]),
    };
    let columns = columns(app, true, false, found, 0);
    let left = 32.0 + columns.number + either(app.row_h() < COMPACT_ROW, 0.0, 52.0);
    let word = |(word, hit): &(String, bool)| {
        let font = theme::figtree(either(*hit, Medium, Normal));
        let word = span::<(), _>(format!("{word} ")).font(font);
        word.color(either(*hit, TEXT, SUB))
    };
    let rows = found.iter().zip(shown).enumerate();
    let rows = rows.map(|(n, (song, hit))| {
        let lyric = rich_text(hit.words.iter().map(word).collect::<Vec<_>>());
        let lyric = container(lyric.size(14).line_height(1.4));
        let key = words.to_string();
        let jump = task(move |a| a.play_line(&key, n, true));
        let lyrics = format!("lyrics:{}", song.id);
        let load = task(move |a| a.request(&lyrics, 0));
        let lyric = mouse_area(lyric).on_press(jump).on_enter(load);
        let lyric = lyric.interaction(iced::mouse::Interaction::Pointer);
        let lyric = container(lyric).padding(padding::left(left).right(18).bottom(10));
        let row = down![0; track(app, song, (n, n + 1), words, columns), lyric];
        container(row).id(LYRIC_ROW).into()
    });
    let rows = Column::with_children(rows).padding([0.0, PAD]);
    down![0; table_head(app, columns, 16.0), rows].into()
}

pub(super) fn search_tabs(app: &App) -> (&'static [&'static str], f32) {
    let count = either(app.cfg.settings.lyrics_search, TABS.len(), LYRICS_TAB);
    let left = either(
        app.search.tab == 0,
        ((app.main_w() - WIDTH) / 2.0).max(PAD),
        PAD,
    );
    (&TABS[..count], left)
}

pub(super) fn search<'a>(app: &'a App, find: &str) -> Option<El<'a>> {
    if find.is_empty() {
        return browse(app);
    }
    let lists @ (artists, albums, songs) = app.data::<Trio>(&app.route)?;
    let playlists = matching_playlists(app, find);
    let only_playlists = artists.is_empty() && albums.is_empty() && songs.is_empty();
    let nothing = only_playlists && playlists.is_empty();
    if nothing && !app.cfg.settings.lyrics_search {
        return Some(no_results(find));
    }
    let (tabs, left) = search_tabs(app);
    let chips = tabs.iter().enumerate().map(|(n, label)| {
        theme::chip_btn(label, app.search.tab == n, task(move |a| a.show_tab(n)))
    });
    let chips = theme::chips(chips).padding(Padding::new(16.0).left(left).right(PAD));
    let cards = |count, card: &dyn Fn(usize) -> El<'a>| -> El<'a> {
        let cards = container(card_grid(app, count, card));
        cards.padding(Padding::from([0, 12]).top(CARDS_TOP)).into()
    };
    let counts = [1, songs.len(), albums.len(), artists.len(), playlists.len()];
    let body: El = match app.search.tab {
        LYRICS_TAB => lyric_results(app, &format!("words:{find}")),
        0 if nothing => no_results(find),
        tab if counts[tab] == 0 => note("There are no results to show.", 16.0, [0.0, PAD]),
        SONGS_TAB => {
            let columns = columns(app, true, false, songs, 0);
            let rows = song_rows(app, songs, columns).padding([0.0, PAD]);
            down![0; table_head(app, columns, 16.0), rows].into()
        }
        ALBUMS_TAB => cards(albums.len(), &|n| {
            let album = &albums[n];
            album_card(app, album, year(album) + &album.artist)
        }),
        ARTISTS_TAB => cards(artists.len(), &|n| artist_card(app, &artists[n])),
        tab if tab == PLAYLISTS_TAB || only_playlists => {
            cards(playlists.len(), &|n| playlist_card(app, playlists[n].1))
        }
        _ => {
            let width = (app.main_w() - 2.0 * PAD).min(WIDTH);
            let mut found = ranked(app, &app.route, lists, (find, &playlists)).into_iter();
            let top = found.next().map(|top| top_result(app, top, width));
            let rows = found.enumerate();
            let rows = rows.map(|(n, found)| found_row(app, n, found, width));
            let list = container(down![16; top, Column::with_children(rows)]).width(width);
            let around = Padding::new(PAD).top(0).left(left);
            container(list).padding(around).into()
        }
    };
    Some(down![0; chips, body].width(Fill).into())
}

pub fn quick(app: &App) -> (Vec<Found<'_>>, usize) {
    let find = app.search.quick.as_deref().unwrap_or("").trim();
    let key = format!("search:{find}");
    let rows: Vec<_> = if find.is_empty() {
        let albums = app.data::<Home>("home").map_or(&[][..], |home| &home[0]);
        let found = |row| Found::new(app, &key, (&[], albums, &[]), (ALBUM, row));
        (0..albums.len()).map(found).collect()
    } else if let Some(lists) = app.data::<Trio>(&key) {
        ranked(app, &key, lists, (find, &matching_playlists(app, find)))
    } else {
        Vec::new()
    };
    let pick = app.search.quick_pick.as_ref();
    let chosen = |f: &Found| pick.is_some_and(|p| (p.0, &*p.1) == (f.kind, f.id));
    let at = rows.iter().position(chosen).unwrap_or(0);
    (rows, at)
}

fn ranked<'a>(app: &'a App, key: &str, lists: &'a Trio, query: (&str, &[Match])) -> Vec<Found<'a>> {
    let (find, playlists) = query;
    let lists: Lists = (&lists.0, &lists.1, &lists.2);
    let (top, mix) = search_hits(lists, find);
    let playlists = playlists.iter().take(3).map(|&(row, _)| (PLAYLIST, row));
    let hits = top.into_iter().chain(playlists).chain(mix);
    let mut found: Vec<_> = hits.map(|hit| Found::new(app, key, lists, hit)).collect();
    let find = crate::api::fold(find);
    found.sort_by_cached_key(|f| match_class(f.kind, f.name, &find));
    found
}

fn match_class(kind: usize, name: &str, find: &str) -> u8 {
    let name = crate::api::fold(name);
    let skip = |text: &str| either(kind == ARTIST && text.starts_with("the "), 4, 0);
    let class = crate::api::rank(&name[skip(&name)..], &find[skip(find)..]);
    class.map_or(4, |class| class.min(4))
}

pub fn search_hits((artists, albums, songs): Lists, find: &str) -> (Option<Hit>, Vec<Hit>) {
    let find = &*crate::api::fold(find);
    let artists = artists.iter().take(2).map(|a| &*a.name);
    let albums = albums.iter().take(4).map(|a| &*a.name);
    let songs = songs.iter().take(10).map(|s| &*s.title);
    let score = |kind| move |(row, name)| (match_class(kind, name, find), (kind, row));
    let mut songs = songs.enumerate().map(score(SONG));
    let mut mix: Vec<_> = songs.by_ref().take(6).collect();
    mix.extend(artists.enumerate().map(score(ARTIST)));
    mix.extend(albums.enumerate().map(score(ALBUM)));
    mix.extend(songs);
    let order = |&&(class, (kind, _)): &&(u8, Hit)| (class, either(class > 3, SONG - kind, kind));
    let top = mix.iter().min_by_key(order).map(|(_, hit)| *hit);
    let hits = mix.into_iter().map(|(_, hit)| hit);
    (top, hits.filter(|hit| Some(*hit) != top).collect())
}
