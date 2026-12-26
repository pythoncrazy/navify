use super::*;
use std::{any::Any, cell::RefCell, sync::Weak};

const KINDS: [&str; 4] = ["Artist", "Album", "Song", "Playlist"];
const ROUTES: [&str; 4] = ["artist", "album", "", "playlist"];
const WIDTH: f32 = 1152.0;
pub(super) const CARDS_TOP: f32 = 27.0;
const TABS: [&str; 6] = ["All", "Songs", "Albums", "Artists", "Playlists", "Lyrics"];
pub const LYRIC_ROW: &str = "lyric row";

type Hit = (usize, usize);
type Lists<'a> = (&'a [Artist], &'a [Album], &'a [Song]);
type Match<'a> = (usize, &'a Playlist);

pub(super) fn matching_playlists<'a>(app: &'a App, find: &str) -> Vec<Match<'a>> {
    let find = crate::api::fold(find);
    let mut buf = String::new();
    let ok = |(_, p): &(usize, &Playlist)| {
        crate::api::fold_into(&mut buf, &p.name);
        buf.contains(&find)
    };
    playlists(app).iter().enumerate().filter(ok).collect()
}

fn all_albums(app: &App) -> impl Iterator<Item = &Album> {
    let home = app.data::<Home>("home").into_iter().flatten();
    let saved = app.data::<Lib>("lib").map(|lib| &lib.albums);
    let all = app.catalog.as_ref().map(|c| &c.data.1);
    home.chain(saved).chain(all).flatten()
}

type AnyWeak = Weak<dyn Any + Send + Sync>;
type GenreCovers = Arc<[Option<Arc<str>>]>;

pub(crate) fn genre_covers(app: &App, genres: &[Genre]) -> GenreCovers {
    let key: [Option<AnyWeak>; 4] = [
        app.page("genres").map(Arc::downgrade),
        app.page("home").map(Arc::downgrade),
        app.page("lib").map(Arc::downgrade),
        app.catalog
            .as_ref()
            .map(|c| Arc::downgrade(&c.data) as AnyWeak),
    ];
    thread_local! {
        static CACHE: RefCell<Option<([Option<AnyWeak>; 4], GenreCovers)>> =
            const { RefCell::new(None) };
    }
    CACHE.with(|slot| {
        let mut saved = slot.borrow_mut();
        let same = |(a, b): (&Option<AnyWeak>, &Option<AnyWeak>)| match (a, b) {
            (Some(a), Some(b)) => a.ptr_eq(b),
            (None, None) => true,
            _ => false,
        };
        if let Some((old, covers)) = saved.as_ref()
            && old.iter().zip(&key).all(same)
        {
            return covers.clone();
        }
        let mut need = hashbrown::HashMap::<String, Vec<usize>>::with_capacity(genres.len());
        for (i, g) in genres.iter().enumerate() {
            need.entry(g.name.to_lowercase()).or_default().push(i);
        }
        let (mut covers, mut buf) = (vec![None; genres.len()], String::new());
        for album in all_albums(app).filter(|a| !a.cover.is_empty()) {
            if need.is_empty() {
                break;
            }
            for g in album.genre_names() {
                let hit = if g.is_ascii() {
                    buf.replace_range(.., g);
                    buf.make_ascii_lowercase();
                    need.remove(&buf)
                } else {
                    need.remove(&g.to_lowercase())
                };
                for i in hit.into_iter().flatten() {
                    covers[i] = Some(album.cover.clone());
                }
            }
        }
        let covers: GenreCovers = covers.into();
        *saved = Some((key, covers.clone()));
        covers
    })
}

#[cfg(test)]
pub fn genre_cover<'a>(app: &'a App, name: &str) -> Option<&'a str> {
    let ok = |a: &&Album| {
        !a.cover.is_empty() && a.genre_names().any(|g| crate::app::same_genre(g, name))
    };
    all_albums(app).find(ok).map(|a| &*a.cover)
}

pub struct Found<'a> {
    pub kind: usize,
    pub cover: &'a str,
    pub name: &'a str,
    pub by: &'a str,
    pub id: &'a str,
    pub live: bool,
    pub open: Message,
    pub play: Message,
    meta: (bool, usize, Message),
}

impl<'a> Found<'a> {
    fn new(app: &'a App, key: &str, (ar, al, so): Lists<'a>, (kind, r): Hit) -> Self {
        let (p, item) = (playlists(app), (kind, ar.get(r), al.get(r), so.get(r)));
        let (cover, name, by, id, starred): (&str, &str, &str, &str, bool) = match item {
            (ARTIST, Some(x), ..) => (&x.cover, &x.name, "", &x.id, x.starred),
            (ALBUM, _, Some(x), _) => (&x.cover, &x.name, &x.artist, &x.id, x.starred),
            (SONG, .., Some(x)) => (&x.cover, &x.title, &x.artist, &x.id, x.starred),
            _ => (&p[r].cover, &p[r].name, &p[r].owner, &p[r].id, false),
        };
        let (live, play, open, menu) = if kind == SONG {
            let live = app.current_song().is_some_and(|s| &*s.id == id);
            let open = go("album", &so[r].album_id);
            let menu = with(App::open_row_menu, (key.into(), r));
            (live, Message::PlayFrom(key.into(), 0, Some(r)), open, menu)
        } else {
            let route = format!("{}:{id}", ROUTES[kind]);
            let live = is_current(app, &route);
            let open = either(id.is_empty(), Message::Noop, Message::Nav(route.clone()));
            let menu = with(App::library_menu, route.clone());
            (live, Message::PlayFrom(route, 0, None), open, menu)
        };
        let (play, meta) = (either(live, Message::Toggle, play), (starred, r, menu));
        Self {
            kind,
            cover,
            name,
            by,
            id,
            live,
            open,
            play,
            meta,
        }
    }
    fn heart(&self, app: &App, always: bool) -> Option<El<'a>> {
        (self.kind != PLAYLIST).then_some(())?;
        let on = app.star_state(self.kind, self.id).unwrap_or(self.meta.0);
        let show = always || on || self.kind == ARTIST;
        show.then(|| star_btn(app, self.kind, self.id, self.meta.0, 16.0))
    }
    fn lines(&self, room: f32, size: f32, weight: iced::font::Weight) -> Column<'a, Message> {
        let dot = either(self.by.is_empty(), "", DOT);
        let line = format!("{}{dot}{}", KINDS[self.kind], self.by);
        down![2; ell(self.name, room, size, weight), ell(line, room, 14.0, Normal).color(SUB)]
    }
}

pub fn no_results<'a>(find: &str) -> El<'a> {
    let title = bold(format!("No results found for \u{201c}{find}\u{201d}"), 24.0);
    let hint = "Make sure that the spelling is correct. Use fewer words or different words.";
    centered_state(down![16; title.align_x(Center), sub(hint, 16.0)], 80, false)
}

pub(super) fn search_tabs(app: &App) -> (&'static [&'static str], f32) {
    let count = either(app.cfg.settings.lyrics_search, TABS.len(), LYRICS_TAB);
    (&TABS[..count], PAD)
}

pub(super) fn search<'a>(app: &'a App, find: &str) -> Option<(El<'a>, Option<El<'a>>)> {
    if find.is_empty() {
        let genres = app.data::<Vec<Genre>>("genres")?;
        let room = (app.main_w() - 24.0).min(WIDTH + 24.0);
        let content: El = if genres.is_empty() {
            note("No genres found.", 16.0, [0.0, PAD])
        } else {
            let columns = (room / 280.0).max(2.0) as usize;
            let width = room / columns as f32 - 24.0;
            let height = (width * 0.5625).round();
            let covers = genre_covers(app, genres);
            grid(
                app,
                genres.len(),
                Some((columns, height + 24.0, 104.0)),
                |n| {
                    let (name, size) = (&genres[n].name, width * 0.45);
                    let label = bold(name, 24.0).wrapping(text::Wrapping::WordOrGlyph);
                    let label = container(label)
                        .max_height((height - 32.0).max(0.0))
                        .clip(true);
                    let style = theme::btn([theme::hue(n); 3], [TEXT; 3], 8.0);
                    let pad = Padding::new(16.0).right((size + 8.0).round());
                    let tile = press(label, pad, style, go("genre", name))
                        .width(width)
                        .height(height);
                    let art = covers[n].as_deref();
                    let Some(art) = art.and_then(|id| app.image(id, app.bucket(size.round())))
                    else {
                        return stack![container(tile).padding(12)].into();
                    };
                    let edge = Space::new().width(width + 8.0).height(height + 8.0);
                    let edge = container(edge).style(theme::bordered(CLEAR, 12, theme::PANEL, 4.0));
                    let turned = container(wrap(tile, Mode::Turned(art, size))).padding(12);
                    stack![turned, container(edge).padding(8)].into()
                },
            )
        };
        let pad = Padding::new(PAD).top(67).bottom(8);
        let title = container(bold("Browse all", 24.0)).padding(pad);
        let body = container(down![0; title, content].width(room + 24.0));
        return Some((centered(body.center_x(Fill)), None));
    }
    let lists @ (artists, albums, songs) = app.data::<Trio>(&app.route)?;
    let playlists = matching_playlists(app, find);
    let only_playlists = artists.is_empty() && albums.is_empty() && songs.is_empty();
    let nothing = only_playlists && playlists.is_empty();
    if nothing && !app.cfg.settings.lyrics_search {
        return Some((centered(no_results(find)), None));
    }
    let (tabs, left) = search_tabs(app);
    let make_chips = || {
        let chip = |(n, &l)| theme::chip_btn(l, app.search.tab == n, with(App::show_tab, n));
        let chips = theme::chips(tabs.iter().enumerate().map(chip));
        chips.padding(Padding::new(16.0).left(left).right(PAD))
    };
    let chips = make_chips();
    let mut sticky_cols = None;
    let cards = |count, card: &dyn Fn(usize) -> El<'a>| -> El<'a> {
        let cards = container(grid(app, count, None, card));
        cards.padding(Padding::from([0, 12]).top(CARDS_TOP)).into()
    };
    let counts = [1, songs.len(), albums.len(), artists.len(), playlists.len()];
    let body: El = match app.search.tab {
        LYRICS_TAB => {
            let words = &format!("words:{find}");
            let page = app.page(words);
            match page.and_then(|p| Some((p, p.downcast_ref::<LyricHits>()?))) {
                Some((page, (found, shown))) if !found.is_empty() => {
                    let cols = columns(app, true, false, found, 0);
                    sticky_cols = Some(cols);
                    let compact = app.row_h() < COMPACT_ROW;
                    let left = 32.0 + cols.0[3] + either(compact, 0.0, 52.0);
                    let text_w = (app.main_w() - 2.0 * PAD - left - 18.0).max(1.0);
                    let opts = (text_w.to_bits(), compact);
                    let build = || {
                        let mut tops = Vec::with_capacity(shown.len() + 1);
                        let mut runs = Vec::with_capacity(shown.len());
                        let (mut y, row_h, mut plain) = (0.0f32, app.row_h(), String::new());
                        for hit in shown {
                            tops.push(y);
                            plain.clear();
                            let mut merged = Vec::<(String, bool)>::new();
                            for (w, on) in &hit.words {
                                plain.extend([w.as_str(), " "]);
                                if merged.last().is_none_or(|(_, p)| p != on) {
                                    merged.push((String::new(), *on));
                                }
                                let s = &mut merged.last_mut().expect("merged").0;
                                s.extend([w.as_str(), " "]);
                            }
                            let n = theme::wrapped_lines(plain.trim_end(), text_w, 14.0, Normal);
                            y += row_h + n as f32 * 19.6 + 10.0;
                            runs.push(merged);
                        }
                        tops.push(y);
                        (opts, (tops, runs))
                    };
                    let layout =
                        App::page_index(page, &app.pages.lyric_layout, |s| *s == opts, build);
                    let (tops, runs) = &*layout;
                    let ((offset, view), count) = (app.list_window(list_y(app)), found.len());
                    let at = |y: f32| tops.partition_point(|&top| top < y);
                    let mut first = at(offset).saturating_sub(4);
                    let mut end = (at(offset + view) + 3).min(count);
                    if app.selection.is_in(words)
                        && let Some((_, row)) = &app.selection.at
                    {
                        let row = (*row).min(count - 1);
                        (first, end) = (first.min(row), end.max(row + 1));
                    }
                    first = first.min(end);
                    let rows = (first..end).map(|n| {
                        let song = &found[n];
                        let spans = runs[n].iter().map(|(text, hit)| {
                            let font = theme::figtree(either(*hit, Medium, Normal));
                            span::<(), _>(text.clone()).font(font).color(either(*hit, TEXT, SUB))
                        });
                        let lyric = rich_text(spans.collect::<Vec<_>>()).size(14).line_height(1.4);
                        let jump = with(|a, (k, n)| a.play_line(&k, n, true), (words.to_string(), n));
                        let load = with(|a, k| a.request(&k, 0), format!("lyrics:{}", song.id));
                        let lyric = mouse_area(lyric).on_press(jump).on_enter(load);
                        let lyric = lyric.interaction(iced::mouse::Interaction::Pointer);
                        let pad = padding::left(left).right(18).bottom(10);
                        let row = down![0; track(app, song, (n, n + 1), words, cols), container(lyric).padding(pad)];
                        container(row).id(format!("{LYRIC_ROW}#{n}")).into()
                    });
                    let top = Space::new().height(tops[first]);
                    let bot = Space::new().height((tops[count] - tops[end]).max(0.0));
                    let list = down![0; top].extend(rows).push(bot);
                    let list = container(wrap(list, Mode::Rows(first, true))).padding([0.0, PAD]);
                    down![0; table_head(app, cols, 16.0), list].into()
                }
                Some(_) => note("No lyrics contain these words.", 16.0, [0.0, PAD]),
                None => note(&app.lyrics.status, 16.0, [0.0, PAD]),
            }
        }
        0 if nothing => no_results(find),
        tab if counts[tab] == 0 => note("There are no results to show.", 16.0, [0.0, PAD]),
        SONGS_TAB => {
            let cols = columns(app, true, false, songs, 0);
            sticky_cols = Some(cols);
            let rows = song_rows(app, songs, cols).padding([0.0, PAD]);
            down![0; table_head(app, cols, 16.0), rows].into()
        }
        2 => cards(albums.len(), &|n| {
            album_card(app, &albums[n], year(&albums[n]) + &albums[n].artist)
        }),
        3 => cards(artists.len(), &|n| artist_card(app, &artists[n])),
        tab if tab == 4 || only_playlists => {
            cards(playlists.len(), &|n| playlist_card(app, playlists[n].1))
        }
        _ => {
            let width = (app.main_w() - 2.0 * PAD).min(WIDTH);
            let follow_w = theme::width("Following", 14.0, Bold) + 2.0 * theme::PILL_X;
            let narrow = width < 360.0;
            let (art_sz, gap) = either(narrow, (56.0, 12.0), (72.0, 24.0));
            let mut found = ranked(app, &app.route, lists, (find, &playlists)).into_iter();
            let top = found.next().map(|f| {
                let heart_w = match f.kind {
                    ARTIST => follow_w + 16.0,
                    PLAYLIST => 0.0,
                    _ => 48.0,
                };
                let room = (width - 80.0 - art_sz - 2.0 * gap - heart_w).max(0.0);
                let size = either(narrow, 20.0, 24.0);
                let (heart, lines) = (f.heart(app, true), f.lines(room, size, Bold));
                let glyph = icon(play_icon(app, f.live), 19.0).color(BG).center();
                let play = square(glyph, 48.0, theme::accent(1.0), f.play);
                let tools = across![16; heart, grow(play, 1.0)];
                let art = cover(app, f.cover, art_sz, f.kind == ARTIST);
                let line = across![gap; art, lines.width(Fill), tools];
                let bg = [color!(0x181818), theme::MENU, theme::MENU];
                let style = theme::btn(bg, [TEXT; 3], 8.0);
                mouse_area(press(line, 16, style, f.open)).on_right_press(f.meta.2)
            });
            let tools_w = 40.0 + follow_w;
            let min_kind = theme::width("Playlist", 12.0, Bold) + 16.0;
            let kind_w = ((width - 48.0 - tools_w) * 7.0 / 37.0).max(min_kind);
            let tight = width < 440.0;
            let row_art = either(tight, 48.0, 64.0);
            let sel = app.menu.is_some() && app.selection.is_in(&app.route);
            let rows = found.enumerate().map(|(n, f)| {
                let tag_id = format!("{}#m{n}", app.route);
                let (hot, is_artist) = (hovered(app, &tag_id), f.kind == ARTIST);
                let over = hot.then(|| (f.live && app.playing, f.play.clone()));
                let art = cover_play(
                    cover(app, f.cover, row_art, is_artist),
                    row_art,
                    is_artist,
                    over,
                );
                let dots = hot.then(|| {
                    let open = menu_below(f.meta.2.clone(), 9.0, 8.0);
                    focus_btn(icon_btn(icon::DOTS, 16.0, None), open, 16.0, false)
                });
                let row_tools_w = match (tight, f.kind) {
                    (true, PLAYLIST) => 32.0,
                    (true, k) if k != ARTIST => 72.0,
                    _ => tools_w,
                };
                let text_w = (width - 48.0 - row_tools_w - kind_w - (row_art + 12.0)).max(0.0);
                let tools = container(across![8; dots, f.heart(app, hot)]).align_right(row_tools_w);
                let kind = container(tag(bold(KINDS[f.kind], 12.0), [5, 8])).width(kind_w);
                let lead = across![12; art, f.lines(text_w, 16.0, Medium)].width(Fill);
                let line = across![16; lead, kind, tools].height(either(tight, 64, 80));
                let pad = Padding::new(8.0).left(12).right(4);
                let has_menu = match f.kind {
                    SONG => sel && app.selection.rows.contains(&f.meta.1),
                    _ => app.menu_on(&format!("{}:{}", ROUTES[f.kind], f.id)),
                };
                let line = hot_row(tag_id, either(hot || has_menu, 0.1, 0.0), line.padding(pad));
                let mut line = line.on_right_press(f.meta.2).on_double_click(f.play);
                if f.kind != SONG {
                    line = line.on_press(f.open);
                }
                line.into()
            });
            let list = container(down![16; top, Column::with_children(rows)]).width(width);
            let pad = Padding::new(PAD).top(0).left(left);
            container(list).padding(pad).into()
        }
    };
    let sticky = (app.scroll().0 > 0.0).then(|| {
        let bar = container(centered(make_chips().width(Fill))).style(fill(theme::PANEL, 0.0));
        let head = sticky_cols.map(|c| {
            let head = centered(table_head(app, c, 0.0));
            container(head).style(fill(color!(0x181818), 0.0))
        });
        down![0; bar, head].into()
    });
    Some((centered(down![0; chips, body].width(Fill)), sticky))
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

fn scored((ar, al, so): Lists, find: &str, pls: Option<&[Match]>) -> Vec<Hit> {
    let find = &*crate::api::fold(find);
    let mut name = String::new();
    let mut score = |k, r, n: &str| {
        crate::api::fold_into(&mut name, n);
        let skip = |t: &str| either(k == ARTIST && t.starts_with("the "), 4, 0);
        let c = crate::api::rank(&name[skip(&name)..], &find[skip(find)..]);
        (c.map_or(4, |c| c.min(4)), (k, r))
    };
    let so_n = so.len().min(10);
    let mut mix = Vec::with_capacity(so_n + ar.len().min(2) + al.len().min(4) + 3);
    mix.extend((0..so_n.min(6)).map(|r| score(SONG, r, &so[r].title)));
    mix.extend((0..ar.len().min(2)).map(|r| score(ARTIST, r, &ar[r].name)));
    mix.extend((0..al.len().min(4)).map(|r| score(ALBUM, r, &al[r].name)));
    mix.extend((6..so_n).map(|r| score(SONG, r, &so[r].title)));
    let key = |&(_, &(c, (k, _))): &(usize, &(u8, Hit))| (c, either(c > 3, SONG - k, k));
    if let Some((i, _)) = mix.iter().enumerate().min_by_key(key) {
        mix[..=i].rotate_right(1);
    }
    if let Some(pls) = pls {
        let (at, p) = (mix.len().min(1), &pls[..pls.len().min(3)]);
        let p = p.iter().map(|&(r, p)| score(PLAYLIST, r, &p.name));
        mix.splice(at..at, p);
        mix.sort_by_key(|&(c, _)| c);
    }
    mix.into_iter().map(|(_, hit)| hit).collect()
}

fn ranked<'a>(app: &'a App, key: &str, lists: &'a Trio, q: (&str, &[Match])) -> Vec<Found<'a>> {
    let lists: Lists = (&lists.0, &lists.1, &lists.2);
    let hits = scored(lists, q.0, Some(q.1)).into_iter();
    hits.map(|hit| Found::new(app, key, lists, hit)).collect()
}

#[cfg(test)]
pub fn search_hits(lists: Lists, find: &str) -> (Option<Hit>, Vec<Hit>) {
    let mut hits = scored(lists, find, None).into_iter();
    (hits.next(), hits.collect())
}
