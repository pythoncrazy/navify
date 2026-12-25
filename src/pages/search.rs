use super::*;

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
    let ok = |(_, p): &(usize, &Playlist)| crate::api::fold(&p.name).contains(&find);
    playlists(app).iter().enumerate().filter(ok).collect()
}

fn all_albums(app: &App) -> impl Iterator<Item = &Album> {
    let home = app.data::<Home>("home").into_iter().flatten();
    let saved = app.data::<Lib>("lib").map(|lib| &lib.albums);
    let all = app.catalog.as_ref().map(|c| &c.data.1);
    home.chain(saved).chain(all).flatten()
}

fn same_genre(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

pub fn genre_cover<'a>(app: &'a App, name: &str) -> Option<&'a str> {
    let ok = |a: &&Album| !a.cover.is_empty() && a.genre_names().any(|g| same_genre(g, name));
    all_albums(app).find(ok).map(|a| &*a.cover)
}

pub struct Found<'a> {
    pub kind: usize,
    pub cover: &'a str,
    pub name: &'a str,
    pub by: &'a str,
    pub id: &'a str,
    starred: bool,
    row: usize,
    pub live: bool,
    pub open: Message,
    pub play: Message,
    menu: Message,
}

impl<'a> Found<'a> {
    fn new(app: &'a App, key: &str, (ar, al, so): Lists<'a>, (kind, r): Hit) -> Self {
        let p = playlists(app);
        let item = (kind, ar.get(r), al.get(r), so.get(r));
        let (cover, name, by, id, starred): (&str, &str, &str, &str, bool) = match item {
            (ARTIST, Some(x), ..) => (&x.cover, &x.name, "", &x.id, x.starred),
            (ALBUM, _, Some(x), _) => (&x.cover, &x.name, &x.artist, &x.id, x.starred),
            (SONG, .., Some(x)) => (&x.cover, &x.title, &x.artist, &x.id, x.starred),
            _ => (&p[r].cover, &p[r].name, &p[r].owner, &p[r].id, false),
        };
        let (live, play, open, menu) = if kind == SONG {
            let live = app.current_song().is_some_and(|s| &*s.id == id);
            let open = go("album", &so[r].album_id);
            let menu = Message::RowMenu(key.into(), r);
            (live, Message::PlayAt(key.into(), r), open, menu)
        } else {
            let route = format!("{}:{id}", ROUTES[kind]);
            let live = is_current(app, &route);
            let open = either(id.is_empty(), Message::Noop, Message::Nav(route.clone()));
            let menu = Message::LibraryMenu(route.clone());
            (live, Message::PlayPage(route, 0), open, menu)
        };
        let play = either(live, Message::Toggle, play);
        Self {
            kind,
            cover,
            name,
            by,
            id,
            starred,
            row: r,
            live,
            open,
            play,
            menu,
        }
    }
    fn heart(&self, app: &App, always: bool) -> Option<El<'a>> {
        if self.kind == PLAYLIST {
            return None;
        }
        let on = app.star_state(self.kind, self.id).unwrap_or(self.starred);
        let show = always || on || self.kind == ARTIST;
        show.then(|| heart_btn(app, self.kind, self.id, self.starred, 16.0))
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
    let mid = ((app.main_w() - WIDTH) / 2.0).max(PAD);
    (&TABS[..count], either(app.search.tab == 0, mid, PAD))
}

pub(super) fn search<'a>(app: &'a App, find: &str) -> Option<El<'a>> {
    if find.is_empty() {
        let genres = app.data::<Vec<Genre>>("genres")?;
        let room = (app.main_w() - 24.0).min(WIDTH + 24.0);
        let columns = (room / 280.0).max(2.0) as usize;
        let width = room / columns as f32 - 24.0;
        let (height, (top, view_h)) = ((width * 0.5625).round(), app.list_window(104.0));
        let step = height + 24.0;
        let at = |y: f32| (y / step).max(0.0) as usize * columns;
        let last = (at(top + view_h) + columns).min(genres.len());
        let first = at(top).min(last);
        let mut covers = vec![None; last - first];
        let mut todo: Vec<_> = (0..last - first).collect();
        for album in all_albums(app).filter(|a| !a.cover.is_empty()) {
            if todo.is_empty() {
                break;
            }
            for g in album.genre_names() {
                todo.retain(|&i| {
                    let hit = same_genre(&genres[first + i].name, g);
                    if hit {
                        covers[i] = Some(&*album.cover);
                    }
                    !hit
                });
            }
        }
        let tiles = grid(app, genres.len(), Some((columns, step, 104.0)), |n| {
            let name = &genres[n].name;
            let label = bold(name, 24.0).wrapping(text::Wrapping::WordOrGlyph);
            let style = theme::btn([theme::hue(n); 3], [TEXT; 3], 8.0);
            let pad = Padding::new(16.0).right(76);
            let tile = press(label, pad, style, go("genre", name));
            let (tile, size) = (tile.width(width).height(height), width * 0.45);
            let art = (first..last)
                .contains(&n)
                .then(|| covers[n - first])
                .flatten();
            let Some(art) = art.and_then(|id| app.image(id, app.bucket(size.round()))) else {
                return stack![container(tile).padding(12)].into();
            };
            let edge_b = border::rounded(12).color(theme::PANEL).width(4);
            let outline = container::Style::default().border(edge_b);
            let edge = Space::new().width(width + 8.0).height(height + 8.0);
            let edge = container(container(edge).style(move |_| outline)).padding(8);
            let turned = container(wrap(tile, Mode::Turned(art, size))).padding(12);
            stack![turned, edge].into()
        });
        let title =
            container(bold("Browse all", 24.0)).padding(Padding::new(PAD).top(67).bottom(8));
        let body = container(down![0; title, tiles].width(room + 24.0));
        return Some(body.center_x(Fill).into());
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
        let cards = container(grid(app, count, None, card));
        cards.padding(Padding::from([0, 12]).top(CARDS_TOP)).into()
    };
    let counts = [1, songs.len(), albums.len(), artists.len(), playlists.len()];
    let body: El = match app.search.tab {
        LYRICS_TAB => {
            let words = &format!("words:{find}");
            let page = app.page(words);
            match page.and_then(|p| p.downcast_ref::<LyricHits>()) {
                Some((found, shown)) if !found.is_empty() => {
                    let page = page.expect("lyric page");
                    let cols = columns(app, true, false, found, 0);
                    let compact = app.row_h() < COMPACT_ROW;
                    let left = 32.0 + cols.number + either(compact, 0.0, 52.0);
                    let text_w = (app.main_w() - 2.0 * PAD - left - 18.0).max(1.0);
                    let opts = (text_w.to_bits(), compact);
                    let layout = App::page_index(
                        page,
                        &app.pages.lyric_layout,
                        |&s| s == opts,
                        || {
                            let (mut tops, mut runs) = (
                                Vec::with_capacity(shown.len() + 1),
                                Vec::with_capacity(shown.len()),
                            );
                            let (mut y, row_h) = (0.0f32, app.row_h());
                            for hit in shown {
                                tops.push(y);
                                let (mut merged, mut plain) =
                                    (Vec::<(String, bool)>::new(), String::new());
                                for (w, on) in &hit.words {
                                    if !plain.is_empty() {
                                        plain.push(' ');
                                    }
                                    plain.push_str(w);
                                    if let Some(last) = merged.last_mut().filter(|(_, p)| *p == *on)
                                    {
                                        last.0.push_str(w);
                                        last.0.push(' ');
                                    } else {
                                        merged.push((format!("{w} "), *on));
                                    }
                                }
                                y += row_h
                                    + theme::wrapped_lines(&plain, text_w, 14.0, Normal) as f32
                                        * 19.6
                                    + 10.0;
                                runs.push(merged);
                            }
                            tops.push(y);
                            (opts, crate::app::LyricLayout { tops, runs })
                        },
                    );
                    let ((offset, view), count) = (app.list_window(list_y(app)), found.len());
                    let mut first = layout
                        .tops
                        .partition_point(|&y| y < offset)
                        .saturating_sub(4);
                    let mut end =
                        (layout.tops.partition_point(|&y| y < offset + view) + 3).min(count);
                    if app.selection.is_in(words)
                        && let Some((_, row)) = &app.selection.at
                    {
                        let row = (*row).min(count - 1);
                        (first, end) = (first.min(row), end.max(row + 1));
                    }
                    first = first.min(end);
                    let rows = (first..end).map(|n| {
                        let song = &found[n];
                        let spans = layout.runs[n].iter().map(|(text, hit)| {
                            let font = theme::figtree(either(*hit, Medium, Normal));
                            span::<(), _>(text.clone())
                                .font(font)
                                .color(either(*hit, TEXT, SUB))
                        });
                        let lyric = rich_text(spans.collect::<Vec<_>>())
                            .size(14)
                            .line_height(1.4);
                        let (key, lyrics) = (words.to_string(), format!("lyrics:{}", song.id));
                        let jump = task(move |a| a.play_line(&key, n, true));
                        let load = task(move |a| a.request(&lyrics, 0));
                        let lyric = mouse_area(lyric).on_press(jump).on_enter(load);
                        let lyric = lyric.interaction(iced::mouse::Interaction::Pointer);
                        let pad = padding::left(left).right(18).bottom(10);
                        let row = down![0; track(app, song, (n, n + 1), words, cols), container(lyric).padding(pad)];
                        container(row).id(format!("{LYRIC_ROW}#{n}")).into()
                    });
                    let top_gap = Space::new().height(layout.tops[first]);
                    let bot_gap =
                        Space::new().height((layout.tops[count] - layout.tops[end]).max(0.0));
                    let list = wrap(
                        down![0; top_gap].extend(rows).push(bot_gap),
                        Mode::Rows(first, true),
                    );
                    down![0; table_head(app, cols, 16.0), container(list).padding([0.0, PAD])]
                        .into()
                }
                Some(_) => note("No lyrics contain these words.", 16.0, [0.0, PAD]),
                None => note(&app.lyrics.status, 16.0, [0.0, PAD]),
            }
        }
        0 if nothing => no_results(find),
        tab if counts[tab] == 0 => note("There are no results to show.", 16.0, [0.0, PAD]),
        SONGS_TAB => {
            let cols = columns(app, true, false, songs, 0);
            down![0; table_head(app, cols, 16.0), song_rows(app, songs, cols).padding([0.0, PAD])]
                .into()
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
            let mut found = ranked(app, &app.route, lists, (find, &playlists)).into_iter();
            let top = found.next().map(|f| {
                let [edge, art, gap, play, tool] = [16.0, 72.0, 24.0, 48.0, 32.0];
                let heart_w = match f.kind {
                    ARTIST => follow_w + edge,
                    PLAYLIST => 0.0,
                    _ => tool + edge,
                };
                let room = width - 2.0 * edge - art - 2.0 * gap - play - heart_w;
                let (heart, lines) = (f.heart(app, true), f.lines(room, 24.0, Bold));
                let glyph = icon(play_icon(app, f.live), 19.0).color(BG).center();
                let play = square(glyph, play, theme::accent(1.0), f.play);
                let tools = across![edge; heart, grow(play, 1.0)];
                let art = cover(app, f.cover, art, f.kind == ARTIST);
                let line = across![gap; art, lines.width(Fill), tools];
                let style = theme::btn([0.1, 0.2, 0.1].map(tint), [TEXT; 3], 6.0);
                mouse_area(press(line, edge, style, f.open)).on_right_press(f.menu)
            });
            let tools_w = 40.0 + follow_w;
            let min_kind = theme::width("Playlist", 12.0, Bold) + 16.0;
            let kind_w = ((width - 48.0 - tools_w) * 7.0 / 37.0).max(min_kind);
            let text_w = width - 48.0 - tools_w - kind_w - 76.0;
            let sel = app.menu.is_some() && app.selection.is_in(&app.route);
            let rows = found.enumerate().map(|(n, f)| {
                let tag_id = format!("{}#m{n}", app.route);
                let (hot, is_artist) = (hovered(app, &tag_id), f.kind == ARTIST);
                let over = hot.then(|| (f.live && app.playing, f.play.clone()));
                let art = cover_play(cover(app, f.cover, 64.0, is_artist), 64.0, is_artist, over);
                let dots = hot.then(|| {
                    let open = Message::MenuBelow(Box::new(f.menu.clone()), 9.0, 8.0);
                    focus_btn(icon_btn(icon::DOTS, 16.0, None), open, 16.0, false)
                });
                let tools = container(across![8; dots, f.heart(app, hot)]).align_right(tools_w);
                let kind = container(tag(bold(KINDS[f.kind], 12.0), [5, 8])).width(kind_w);
                let lead = across![12; art, f.lines(text_w, 16.0, Medium)].width(Fill);
                let line = across![16; lead, kind, tools].height(80);
                let pad = Padding::new(8.0).left(12).right(4);
                let has_menu = match f.kind {
                    SONG => sel && app.selection.rows.contains(&f.row),
                    _ => app.menu.is_some() && app.menu_on(&format!("{}:{}", ROUTES[f.kind], f.id)),
                };
                let line = hot_row(tag_id, either(hot || has_menu, 0.1, 0.0), line.padding(pad));
                let mut line = line.on_right_press(f.menu).on_double_click(f.play);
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

fn scored((ar, al, so): Lists, find: &str, pls: Option<&[Match]>) -> Vec<Hit> {
    let find = &*crate::api::fold(find);
    let score = |k, r, n: &str| {
        let name = crate::api::fold(n);
        let skip = |t: &str| either(k == ARTIST && t.starts_with("the "), 4, 0);
        let c = crate::api::rank(&name[skip(&name)..], &find[skip(find)..]);
        (c.map_or(4, |c| c.min(4)), (k, r))
    };
    let mut so = (0..so.len().min(10)).map(|r| score(SONG, r, &so[r].title));
    let mut mix: Vec<_> = so.by_ref().take(6).collect();
    mix.extend((0..ar.len().min(2)).map(|r| score(ARTIST, r, &ar[r].name)));
    mix.extend((0..al.len().min(4)).map(|r| score(ALBUM, r, &al[r].name)));
    mix.extend(so);
    if let Some((i, _)) = mix
        .iter()
        .enumerate()
        .min_by_key(|(_, (c, (k, _)))| (*c, either(*c > 3, SONG - k, *k)))
    {
        mix[..=i].rotate_right(1);
    }
    if let Some(pls) = pls {
        let (at, p) = (mix.len().min(1), &pls[..pls.len().min(3)]);
        mix.splice(at..at, p.iter().map(|&(r, p)| score(PLAYLIST, r, &p.name)));
        mix.sort_by_key(|&(c, _)| c);
    }
    mix.into_iter().map(|(_, hit)| hit).collect()
}

fn ranked<'a>(app: &'a App, key: &str, lists: &'a Trio, q: (&str, &[Match])) -> Vec<Found<'a>> {
    let lists: Lists = (&lists.0, &lists.1, &lists.2);
    let hits = scored(lists, q.0, Some(q.1)).into_iter();
    hits.map(|hit| Found::new(app, key, lists, hit)).collect()
}

pub fn search_hits(lists: Lists, find: &str) -> (Option<Hit>, Vec<Hit>) {
    let mut hits = scored(lists, find, None).into_iter();
    (hits.next(), hits.collect())
}
