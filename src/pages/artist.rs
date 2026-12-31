use super::*;
use crate::app::catalog;

const COVER: f32 = 136.0;
const INDENT: f32 = 32.0;
const UNDER_COVER: f32 = 34.0;
const RELEASE_HEAD: f32 = COVER + UNDER_COVER + HEAD;
const RELEASE_GAP: f32 = 64.0;
const ABOUT_HEIGHT: f32 = 516.0;
pub(super) const GROUPS: [(&str, &str); 4] = pairs! {
    "all" => "Popular releases", "album" => "Albums", "single" => "Singles and EPs",
    "compilation" => "Compilations"
};

pub(super) fn release_kind(album: &Album) -> (&'static str, &'static str) {
    let types = &album.release_types;
    let is = |kind: &str| types.iter().any(|t| t.eq_ignore_ascii_case(kind));
    match () {
        _ if album.compilation || is("compilation") => ("Compilation", "compilation"),
        _ if is("single") => ("Single", "single"),
        _ if is("ep") => ("EP", "single"),
        _ => ("Album", "album"),
    }
}

pub(super) fn has_group(albums: &[Album], group: &str) -> bool {
    group == "all" || albums.iter().any(|a| release_kind(a).1 == group)
}

pub(super) fn year(album: &Album) -> String {
    let year = (album.year > 0).then(|| format!("{}{DOT}", album.year));
    year.unwrap_or_default()
}

fn group_label(group: &str) -> &'static str {
    let found = GROUPS[1..].iter().find(|(id, _)| *id == group);
    found.map_or("All", |(_, l)| l)
}

pub(super) struct Discography<'a>(pub &'a str, pub &'a str, pub &'a Artist, pub &'a [Album]);

impl<'a> Discography<'a> {
    pub(super) fn of(app: &'a App) -> Option<Self> {
        let arg = app.route.strip_prefix("discography:")?;
        let (id, group) = arg.split_once(':').unwrap_or((arg, "all"));
        let (artist, albums) = app.data::<ArtistPage>(&format!("artist:{id}"))?;
        let has = has_group(albums, group);
        Some(Self(id, either(has, group, "all"), artist, albums))
    }
    fn order(&self, app: &App) -> Arc<Vec<u32>> {
        let (group, albums) = (self.1, self.3);
        let (by_name, reverse) = (app.artist.by_name, app.artist.reversed);
        let page = app.page(&app.page_key(&app.route)).expect("artist page");
        let same = |(g, n, r): &(String, bool, bool)| (&**g, *n, *r) == (group, by_name, reverse);
        App::page_index(page, &app.artist.order, same, || {
            let mut order = catalog::range(albums.len());
            order.retain(|&i| group == "all" || release_kind(&albums[i as usize]).1 == group);
            if by_name {
                order = catalog::by_text_at(order, |i| (&albums[i].name, true));
            }
            if reverse {
                order.reverse();
            }
            ((group.into(), by_name, reverse), order)
        })
    }
    fn releases(&self, app: &'a App) -> impl Iterator<Item = (&'a Album, f32, f32)> + use<'a> {
        let (albums, order, mut top, row_h) = (self.3, self.order(app), grid_y(app), app.row_h());
        (0..order.len()).map(move |i| {
            let album = &albums[order[i] as usize];
            let songs = app.data::<AlbumPage>(&format!("album:{}", album.id));
            let count = songs.map(|(_, s)| s.len()).filter(|&n| n > 0);
            let count = count.unwrap_or(album.song_count as usize);
            let height = RELEASE_HEAD + count as f32 * row_h + RELEASE_GAP;
            top += height;
            (album, top - height, height)
        })
    }
    fn tools(&self, app: &'a App) -> El<'a> {
        let is_open = app.menu_is(&MenuKind::Disc);
        let caret = either(is_open, theme::fill::CARET_UP, theme::fill::CARET);
        let group = across![4; txt(group_label(self.1), 14.0), theme::filled(caret, 14.0)];
        let open = with(App::open_menu, MenuKind::Disc);
        let group = link_btn(group, either(is_open, TEXT, SUB), open);
        let view = either(app.cfg.settings.disc_grid, icon::GRID, icon::LIST);
        let width = (app.main_w() - 2.0 * PAD - 280.0).max(0.0);
        let artist = theme::ulink(&*self.2.name, width, 24.0, Bold, TEXT, go("artist", self.0));
        let order = either(app.artist.by_name, "Name", "Release date");
        across![16; artist, horizontal(), group, picker(app, MenuKind::View, order, view)].into()
    }
}

pub(crate) fn disc_keys(app: &App) -> Vec<String> {
    let disc = Discography::of(app).filter(|_| !app.cfg.settings.disc_grid);
    let (offset, view) = app.scroll();
    let releases = disc.into_iter().flat_map(|d| d.releases(app));
    let near = releases.take_while(|(_, y, _)| *y < offset + 2.0 * view);
    let near = near.filter(|(_, y, h)| y + h > offset - view);
    near.map(|(a, ..)| format!("album:{}", a.id)).collect()
}

pub fn release_top(app: &App, key: &str) -> Option<f32> {
    let id = key.strip_prefix("album:")?;
    let shown = Discography::of(app).filter(|_| !app.cfg.settings.disc_grid)?;
    Some(shown.releases(app).find(|(a, ..)| *a.id == *id)?.1 + RELEASE_HEAD)
}

pub fn disc_x(app: &App) -> f32 {
    let group = Discography::of(app).map_or("all", |d| d.1);
    let order = either(app.artist.by_name, "Name", "Release date");
    let width = |label, weight| theme::width(label, 14.0, weight);
    let right = app.library_width() + 16.0 + (app.pane_w() + app.main_w()) / 2.0 - PAD;
    right - width(order, Normal) - 40.0 - width(group_label(group), Medium) - 26.0
}

pub(super) fn discography(app: &App) -> Option<(El<'_>, Option<El<'_>>)> {
    let (disc, (offset, view), grid_top) = (Discography::of(app)?, app.scroll(), grid_y(app));
    let head = container(disc.tools(app)).padding(Padding::new(PAD).top(68).bottom(0));
    let head = head.height(grid_top);
    let tools_bar = || {
        let tools = container(disc.tools(app)).padding([0.0, PAD]).center_y(56);
        sticky_bar(tools.width(Fill), theme::PANEL)
    };
    if app.cfg.settings.disc_grid {
        let order = disc.order(app);
        let cards = grid(app, order.len(), None, |n| {
            let album = &disc.3[order[n] as usize];
            album_card(app, album, year(album) + release_kind(album).0)
        });
        let sticky = (offset > grid_top - 120.0).then(tools_bar);
        return Some((centered(down![0; head, cards]), sticky));
    }
    let (mut gap, mut list, mut top_album) = (0.0, down![0; head], None);
    for (album, y, height) in disc.releases(app) {
        if top_album.is_none() && y + height > offset + 120.0 {
            top_album = Some(album);
        }
        if y + height < offset - 200.0 || y > offset + view + 200.0 {
            gap += height;
            continue;
        }
        let key = &format!("album:{}", album.id);
        let current = is_current(app, key);
        let play = icon(play_icon(app, current), 14.0).color(BG).center();
        let style = theme::solid([TEXT; 3], BG);
        let play = square(play, 32.0, style, play_message(current, key));
        let heart = container(star_btn(app, ALBUM, &album.id, album.starred, 24.0)).width(24);
        let tools = across![16; play, heart, container(dots(key.clone())).width(24)];
        let open = nav(key);
        let width = (app.main_w() - 3.0 * PAD - (COVER + INDENT)).max(0.0);
        let name = theme::ulink(&*album.name, width, 32.0, Bold, TEXT, open.clone());
        let (kind, count) = (release_kind(album).0, plural(album.song_count, "song"));
        let meta = format!("{kind}{DOT}{}{count}", year(album));
        let info = down![8; name, sub(meta, 14.0), vertical(), tools].padding(padding::bottom(8));
        let art = cover_r(app, &album.cover, app.bucket(COVER), COVER, 4.0);
        let head = row![btn(art, open), info].spacing(PAD).height(COVER);
        let songs = app.data::<AlbumPage>(key).map(|(_, s)| s.as_slice());
        let songs = songs.filter(|s| !s.is_empty());
        let count = songs.map_or(album.song_count as usize, <[Song]>::len);
        let columns = columns(app, true, false, songs.unwrap_or_default(), count);
        let win = (offset - y - RELEASE_HEAD, view);
        let rows = long_list(win, app.row_h(), count, 4, true, |n| {
            let Some(songs) = songs else {
                let bones = across![16; bone(16.0, 14.0, 4.0), bone(240.0, 14.0, 4.0)];
                return bones.padding([0.0, PAD + 16.0]).height(app.row_h()).into();
            };
            let row = track(app, &songs[n], (n, n + 1), key, columns);
            container(row).padding([0.0, PAD]).into()
        });
        let head = head.padding(padding::left(PAD + INDENT).right(PAD));
        let body = down![0; head, Space::new().height(UNDER_COVER), table_head(app, columns, 16.0)];
        list = list.push(Space::new().height(gap));
        list = list.push(body.push(rows).padding(padding::bottom(RELEASE_GAP)));
        gap = 0.0;
    }
    let sticky = top_album.filter(|_| offset > grid_top - 120.0).map(|a| {
        let (route, color) = (format!("album:{}", a.id), head_color(app, &a.cover));
        down![0; title_bar(app, Some(&route), &a.name, color), tools_bar()].into()
    });
    Some((centered(list.push(Space::new().height(gap))), sticky))
}

pub(super) fn artist_counts(artist: &Artist) -> impl Iterator<Item = String> + use<> {
    let counts = [(artist.album_count, "album"), (artist.song_count, "song")];
    let counts = counts.into_iter().filter(|(n, _)| *n > 0);
    counts.map(|(n, w)| plural(n, w))
}

pub(super) fn artist(app: &App) -> Option<(El<'_>, Option<El<'_>>)> {
    let (artist, albums) = app.data::<ArtistPage>(&app.route)?;
    let id = &app.route["artist:".len()..];
    let songs = app.data::<Vec<Song>>(&format!("top:{id}"));
    let songs = songs.map_or(&[][..], |s| s);
    let info = app.data::<Info>(&format!("info:{id}"));
    let (columns, cols) = (app.grid().0, ((app.main_w() - PAD) / 204.0).floor());
    let popular = (!songs.is_empty()).then(|| {
        let latest = albums.first().filter(|_| cols >= 6.0);
        let all = app.artist.top.popular_all;
        let width = (app.main_w() - 2.0 * PAD).max(0.0);
        let latest_w = latest.map_or(0.0, |_| 3.0 * (width + PAD) / cols);
        let room = (width - latest_w).max(0.0);
        let plays_end = (0.664 * room + 21.5).min(0.577 * room + 102.0);
        let shown = &songs[..songs.len().min(either(all, crate::api::POPULAR, 5))];
        let mut columns = super::columns(app, false, false, shown, 0);
        (columns.0[0], columns.0[1]) = ((plays_end - 186.0).max(0.0), 120.0);
        let right = either(latest.is_some(), 0.0, PAD);
        let rows = song_rows(app, shown, columns).padding(padding::left(PAD).right(right));
        let more = (songs.len() > 5).then(|| {
            let label = bold(either(all, "Show less", "See more"), 14.0);
            let flip = act(|a| a.artist.top.popular_all = !a.artist.top.popular_all);
            let more = press(label, 16, theme::link(SUB), flip);
            container(more).padding(Padding::from([0.0, PAD]).bottom(19))
        });
        let popular = down![18; heading(app, "Popular", None), down![0; rows, more]];
        let latest = latest.map(|album| {
            let (route, size) = (
                format!("album:{}", album.id),
                (app.grid().1 - 24.0).max(0.0),
            );
            let name = ell(&*album.name, (latest_w - size - 40.0).max(0.0), 16.0, Bold);
            let lines = down![4; name, sub(year(album) + release_kind(album).0, 14.0)];
            let line = across![16; cover(app, &album.cover, size, false), lines];
            let card = press(line, 12, theme::track(), nav(route.clone())).width(Fill);
            let play_route = route.clone();
            let play = move |alpha| {
                let play = container(play_btn(app, 48.0, &play_route, alpha));
                play.align_right(Fill).align_bottom(Fill).padding(16).into()
            };
            let card = stack![card, rise(app.playing && app.source.page == route, play)];
            let card = mouse_area(card).on_right_press(with(App::library_menu, route.clone()));
            let card = container(warm(app, card, route)).padding([0.0, PAD - 12.0]);
            down![8; heading(app, "Latest release", None), card].width(Fill)
        });
        let pop_w = (width + PAD + right - latest_w).max(0.0);
        row![popular.width(pop_w), latest].padding(padding::top(5))
    });
    let releases = (!albums.is_empty()).then(|| {
        let data = app.page(&app.route).expect("artist page");
        let chosen = usize::from(app.artist.top.chip);
        let selected = either(has_group(albums, GROUPS[chosen].0), chosen, 0);
        let (group, options) = (GROUPS[selected].0, (columns, selected));
        let build = || {
            let (groups, rows) = (GROUPS.map(|(g, _)| has_group(albums, g)), 0..albums.len());
            let rows = if selected > 0 {
                let in_g = |&i: &usize| release_kind(&albums[i]).1 == group;
                rows.filter(in_g).take(columns).collect()
            } else {
                let ranks = rows.map(|i| (i, u8::from(i != 0)));
                crate::api::top(albums, columns, ranks, |a| a.play_count).collect()
            };
            (options, (groups, rows))
        };
        let shown = App::page_index(data, &app.artist.shelf, |s| *s == options, build);
        let (groups, rows) = &*shown;
        let chips = GROUPS.iter().enumerate().filter(|(n, _)| groups[*n]);
        let chips = chips.map(|(n, (_, label))| {
            theme::chip_btn(
                label,
                selected == n,
                act(move |a| a.artist.top.chip = n as u8),
            )
        });
        let cards = rows.iter().enumerate().map(|(n, &row)| {
            let album = &albums[row];
            let line = match (n, selected) {
                (0, 0) => format!("Latest Release{DOT}{}", release_kind(album).0),
                _ => year(album) + release_kind(album).0,
            };
            album_card(app, album, line)
        });
        let all = Some(format!("discography:{id}:{group}"));
        let cards = row(cards).padding(Padding::from([0, 12]).top(4));
        down![14; heading(app, "Discography", all), theme::chips(chips).padding([0.0, PAD]), cards]
    });
    let similar = info.into_iter().flat_map(|i| &i.similar).take(columns);
    let similar = similar.map(|a| artist_card(app, a));
    let appears = app.data::<Vec<Album>>(&format!("appears:{id}"));
    let appears = appears.into_iter().flatten().take(columns);
    let appears = appears.map(|a| album_card(app, a, year(a) + release_kind(a).0));
    let bio = info.map(|i| &*i.biography).filter(|b| !b.is_empty());
    let about = bio.map(|bio| {
        let width = ((2.0 * (app.main_w() - 2.0 * PAD) - 24.0) / 3.0)
            .floor()
            .max(372.0);
        let aspect = (width / (ABOUT_HEIGHT / 10.0)).round();
        let photo = app.image(&format!("b{aspect}:{}", artist.cover), LARGE);
        let photo = photo.map(|h| wide_photo(h, ABOUT_HEIGHT, 8.0));
        let plays = fmt_n(artist.play_count as usize);
        let plays = (artist.play_count > 0).then(|| bold(format!("{plays} plays"), 16.0));
        let bio = txt(plain(bio), 16.0).wrapping(Wrapping::WordOrGlyph);
        let lines = down![8; plays, container(bio).max_height(63.0).clip(true)];
        let over = container(container(lines).padding(40).max_width(672)).align_bottom(Fill);
        let back = theme::block(width, ABOUT_HEIGHT, theme::MENU, 8.0);
        let shade = fill(theme::gradient(PI, CLEAR, BG.scale_alpha(0.7)), 8.0);
        let open = with(App::open_modal, (artist.id.clone(), modal::ARTIST));
        let card = btn(stack![back, photo, over.width(Fill).style(shade)], open);
        down![8; heading(app, "About", None), container(card).padding([0.0, PAD])]
    });
    let body = down![40;
        popular, releases, shelf(app, "Similar artists", None, similar),
        shelf(app, "Appears On", None, appears), about
    ];
    let counts: Vec<_> = artist_counts(artist).collect();
    let banner = banner(app);
    let face = || {
        let size = art_px(app);
        let art = cover_r(app, &artist.cover, LARGE, size, size / 2.0);
        wrap(art, Mode::Glow(true))
    };
    let face = container(banner.is_none().then(face)).into();
    let follow = star_btn(app, ARTIST, &artist.id, artist.starred, 0.0);
    let tools = vec![follow, dots(app.route.clone())];
    let meta = sub(counts.join(DOT), 14.0).color(TEXT).into();
    let color = head_color(app, banner.as_deref().unwrap_or(&artist.cover));
    let head = (face, "", &*artist.name, meta);
    let body = body.padding(padding::bottom(PAD * 2.0)).into();
    Some(super::page(app, head, (color, tools, true), body, None))
}
