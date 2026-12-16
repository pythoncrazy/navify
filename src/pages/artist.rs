use iced::widget::column;

use super::*;

const COVER: f32 = 136.0;
const UNDER_COVER: f32 = 34.0;
const RELEASE_HEAD: f32 = COVER + UNDER_COVER + HEAD;
const RELEASE_GAP: f32 = 64.0;
const ABOUT_HEIGHT: f32 = 516.0;
pub(super) const GROUPS: [(&str, &str); 4] = [
    ("all", "Popular releases"),
    ("album", "Albums"),
    ("single", "Singles and EPs"),
    ("compilation", "Compilations"),
];

pub(super) fn release_kind(album: &Album) -> (&'static str, &'static str) {
    let is = |kind: &str| {
        album
            .release_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case(kind))
    };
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

fn year_kind(album: &Album) -> String {
    match album.year {
        0 => release_kind(album).0.into(),
        year => format!("{year}{DOT}{}", release_kind(album).0),
    }
}

fn shelf_rows(albums: &[Album], count: usize, group: usize) -> Vec<usize> {
    let rows = 0..albums.len();
    if group == 0 {
        let ranks = rows.map(|i| Some(u8::from(i != 0)));
        return crate::api::top(albums, count, ranks, |a| a.play_count).collect();
    }
    let in_group = |&i: &usize| release_kind(&albums[i]).1 == GROUPS[group].0;
    rows.filter(in_group).take(count).collect()
}

struct Release<'a> {
    album: &'a Album,
    y: f32,
    height: f32,
}

pub(super) struct Discography<'a> {
    pub(super) id: &'a str,
    pub(super) group: &'a str,
    pub(super) artist: &'a Artist,
    pub(super) albums: &'a [Album],
}

impl<'a> Discography<'a> {
    pub(super) fn of(app: &'a App) -> Option<Self> {
        let arg = app.route.strip_prefix("discography:")?;
        let (id, group) = arg.split_once(':').unwrap_or((arg, "all"));
        let (artist, albums) = app.data::<ArtistPage>(&format!("artist:{id}"))?;
        Some(Self {
            id,
            group,
            artist,
            albums,
        })
    }

    fn order(&self, app: &App) -> Arc<Vec<usize>> {
        let (group, albums) = (self.group, self.albums);
        let (by_name, reverse) = (app.disc_name, app.disc_old);
        let page = app.page(&app.key_of(&app.route)).expect("artist page");
        let same = |(g, n, r): &(String, bool, bool)| (&**g, *n, *r) == (group, by_name, reverse);
        App::page_index(page, &app.disc_order, same, || {
            let in_group = |&i: &usize| group == "all" || release_kind(&albums[i]).1 == group;
            let mut order: Vec<_> = (0..albums.len()).filter(in_group).collect();
            if by_name {
                order.sort_by_cached_key(|&i| albums[i].name.to_lowercase());
            }
            if reverse {
                order.reverse();
            }
            ((group.into(), by_name, reverse), order)
        })
    }

    fn releases(&self, app: &'a App) -> impl Iterator<Item = Release<'a>> + use<'a> {
        let (albums, order) = (self.albums, self.order(app));
        let pages = app.cache.iter().map(|(key, page)| (key, &page.1));
        let lengths = pages.chain(&app.seeds).filter_map(|(key, page)| {
            let (_, songs) = page.downcast_ref::<AlbumPage>()?;
            let id = key.strip_prefix("album:")?;
            (!songs.is_empty()).then_some((id, songs.len()))
        });
        let lengths: HashMap<_, _> = lengths.collect();
        let (mut top, row_height) = (grid_y(app), app.row_h());
        (0..order.len()).map(move |i| {
            let album = &albums[order[i]];
            let count = lengths.get(&*album.id).copied();
            let count = count.unwrap_or(album.song_count as usize);
            let height = RELEASE_HEAD + count as f32 * row_height + RELEASE_GAP;
            top += height;
            Release {
                album,
                y: top - height,
                height,
            }
        })
    }

    fn tools(&self, app: &'a App) -> El<'a> {
        let (caret, color) = match app.menu_is(&MenuKind::Disc) {
            true => (theme::fill::CARET_UP, TEXT),
            false => (theme::fill::CARET, SUB),
        };
        let group = txt(group_label(self.group), 14.0);
        let group = row![group, theme::filled(caret, 14.0)].spacing(4);
        let group = link_btn(group.align_y(Center), color, open_menu(MenuKind::Disc));
        let view = match app.cfg.settings.disc_grid {
            true => icon::GRID,
            false => icon::LIST,
        };
        let width = app.main_w() - 2.0 * PAD - 280.0;
        let open = go("artist", self.id);
        let tools = row![
            theme::ulink(&*self.artist.name, width, 24.0, Bold, TEXT, open),
            Space::new().width(Fill),
            group,
            picker(app, MenuKind::View, order_label(app), view)
        ];
        tools.spacing(16).align_y(Center).into()
    }

    pub(super) fn sticky(&self, app: &'a App, offset: f32) -> Option<El<'a>> {
        let tools = container(self.tools(app)).padding([0.0, PAD]);
        let tools = container(centered(tools.center_y(56).width(Fill)));
        let tools = tools.style(fill(theme::PANEL, 0.0));
        if app.cfg.settings.disc_grid {
            return Some(tools.into());
        }
        let mut releases = self.releases(app);
        let album = releases.find(|r| r.y + r.height > offset + 120.0)?.album;
        let (route, color) = (format!("album:{}", album.id), head_color(app, &album.cover));
        let title = title_bar(app, &route, &album.name, color, true);
        Some(column![title, tools].into())
    }
}

pub(crate) fn disc_keys(app: &App) -> Vec<String> {
    let discography = Discography::of(app).filter(|_| !app.cfg.settings.disc_grid);
    let (offset, view) = app.scroll();
    let releases = discography.into_iter().flat_map(|d| d.releases(app));
    releases
        .take_while(|r| r.y < offset + 2.0 * view)
        .filter(|r| r.y + r.height > offset - view)
        .map(|r| format!("album:{}", r.album.id))
        .collect()
}

fn group_label(group: &str) -> &'static str {
    let group = GROUPS[1..].iter().find(|(id, _)| *id == group);
    group.map_or("All", |(_, label)| label)
}

fn order_label(app: &App) -> &'static str {
    if app.disc_name {
        "Name"
    } else {
        "Release date"
    }
}

pub fn disc_x(app: &App) -> f32 {
    let group = Discography::of(app).map_or("all", |d| d.group);
    let width = |label| theme::width(label, 14.0, Normal);
    let right = app.lib_w() + 16.0 + (app.pane_w() + app.main_w()) / 2.0 - PAD;
    let order = width(order_label(app)) + 24.0;
    right - order - 16.0 - width(group_label(group)) - 18.0 - 8.0
}

pub(super) fn discography(app: &App) -> Option<El<'_>> {
    let discography = Discography::of(app)?;
    let head = container(discography.tools(app));
    let head = head.padding(Padding::new(PAD).top(68).bottom(0));
    let head = head.height(grid_y(app));
    if app.cfg.settings.disc_grid {
        let order = discography.order(app);
        let cards = card_grid(app, order.len(), |n| {
            let album = &discography.albums[order[n]];
            album_card(app, album, year_kind(album))
        });
        return Some(column![head, cards].into());
    }
    let (offset, view) = app.scroll();
    let (mut gap, mut list) = (0.0, column![head]);
    for release in discography.releases(app) {
        if release.y + release.height < offset - 200.0 || release.y > offset + view + 200.0 {
            gap += release.height;
            continue;
        }
        list = list.push(Space::new().height(gap));
        list = list.push(release_section(app, release.album, release.y));
        gap = 0.0;
    }
    Some(list.push(Space::new().height(gap)).into())
}

fn release_head<'a>(app: &'a App, album: &'a Album, key: &str) -> El<'a> {
    let current = is_current(app, key);
    let play = icon(play_icon(app, current), 14.0).color(BG).center();
    let play = theme::square(play, 32.0)
        .style(theme::btn([TEXT; 3], [BG; 3], 16.0))
        .on_press(play_message(app, key));
    let on = app.star_state(ALBUM, &album.id).unwrap_or(album.starred);
    let tools = row![
        play,
        container(heart_btn(ALBUM, &album.id, on, 24.0)).width(24),
        container(dots(album_menu(album))).width(24)
    ];
    let open = Message::Nav(key.into());
    let width = app.main_w() - 3.0 * PAD - 168.0;
    let name = theme::ulink(&*album.name, width, 32.0, Bold, TEXT, open.clone());
    let kind = Some(release_kind(album).0.to_string());
    let year = (album.year > 0).then(|| album.year.to_string());
    let meta = [kind, year, Some(plural(album.song_count, "song"))];
    let meta = meta.into_iter().flatten().collect::<Vec<_>>().join(DOT);
    let info = column![
        name,
        sub(meta, 14.0),
        Space::new().height(Fill),
        tools.spacing(16).align_y(Center)
    ];
    let info = info.spacing(8).height(COVER).padding(padding::bottom(8));
    let art = btn(cover(app, &album.cover, COVER, false), open);
    let head = row![art, info].spacing(PAD).height(COVER);
    let around = Padding::from([0.0, PAD]).left(PAD + 32.0);
    head.padding(around).into()
}

fn release_section<'a>(app: &'a App, album: &'a Album, y: f32) -> El<'a> {
    let key = format!("album:{}", album.id);
    let songs = app.data::<AlbumPage>(&key).map(|(_, songs)| &songs[..]);
    let songs = songs.filter(|songs| !songs.is_empty());
    let count = songs.map_or(album.song_count as usize, <[Song]>::len);
    let columns = columns(app, true, false, count);
    let has_numbers = songs.is_some_and(|songs| songs.iter().all(|s| s.track > 0));
    let shown = visible(app, y + RELEASE_HEAD, app.row_h(), count, 6);
    let rows = shown.clone().map(|n| -> El<'a> {
        let Some(songs) = songs else {
            let bones = row![bone(16.0, 14.0, 4.0), bone(240.0, 14.0, 4.0)].spacing(16);
            let bones = container(bones.align_y(Center)).padding([0.0, PAD + 16.0]);
            return bones.center_y(app.row_h()).into();
        };
        let row = track(app, &songs[n], n, &key, columns, has_numbers);
        container(row).padding([0.0, PAD]).into()
    });
    column![
        release_head(app, album, &key),
        Space::new().height(UNDER_COVER),
        table_head(app, columns, 16.0),
        gaps(shown, count, app.row_h(), rows),
        Space::new().height(RELEASE_GAP)
    ]
    .into()
}

fn popular<'a>(app: &'a App, songs: &'a [Song], latest: Option<&'a Album>) -> El<'a> {
    let all = app.popular_all;
    let width = app.main_w() - 2.0 * PAD;
    let cut = latest.map_or(0.0, |_| 3.0 * (width + PAD) / latest_parts(app));
    let room = width - cut;
    let plays_end = (0.664 * room + 21.5).min(0.577 * room + 102.0);
    let columns = Columns {
        title: plays_end - 186.0,
        second: 120.0,
        added: 0.0,
        number: 18.0,
    };
    let right = if latest.is_some() { 0.0 } else { PAD };
    let rows = songs.iter().take(if all { 10 } else { 5 }).enumerate();
    let rows = rows.map(|(n, song)| {
        let row = track(app, song, n, &app.route, columns, false);
        container(row)
            .padding(padding::left(PAD).right(right))
            .into()
    });
    let more = (songs.len() > 5).then(|| {
        let label = if all { "Show less" } else { "See more" };
        let more = button(bold(label, 14.0)).padding(16);
        let more = more.style(theme::link(SUB));
        let more = more.on_press(act(|a| a.popular_all = !a.popular_all));
        container(more).padding(Padding::from([0.0, PAD]).bottom(19))
    });
    let rows = Column::with_children(rows).push(more);
    let popular = column![heading("Popular", None), rows].spacing(18);
    let latest = latest.map(|album| {
        let size = app.grid().1 - 24.0;
        let name = ell(&*album.name, cut - size - 40.0, 16.0, Bold);
        let lines = column![name, sub(year_kind(album), 14.0)].spacing(4);
        let line = row![cover(app, &album.cover, size, false), lines].spacing(16);
        let card = button(line.align_y(Center)).padding(12).width(Fill);
        let card = card
            .style(theme::track(0.0))
            .on_press(go("album", &album.id));
        let card = container(card).padding([0.0, PAD - 12.0]);
        let latest = column![heading("Latest release", None), card];
        latest.spacing(8).width(Fill)
    });
    let popular = popular.width(width + PAD + right - cut);
    row![popular, latest].padding(padding::top(5)).into()
}

fn latest_parts(app: &App) -> f32 {
    ((app.main_w() - PAD) / 204.0).floor()
}

fn releases_shelf<'a>(app: &'a App, id: &str, albums: &'a [Album]) -> El<'a> {
    let data = app.page(&app.route).expect("artist page");
    let columns = app.grid().0;
    let selected = usize::from(app.disc_chip);
    let options = (columns, app.disc_chip);
    let same = |saved: &_| *saved == options;
    let shown = App::page_index(data, &app.shelf, same, || {
        let groups = GROUPS.map(|(group, _)| has_group(albums, group));
        (options, (groups, shelf_rows(albums, columns, selected)))
    });
    let (groups, rows) = &*shown;
    let chips = GROUPS.iter().enumerate().filter(|(n, _)| groups[*n]);
    let chips = chips.map(|(n, (_, label))| {
        let select = act(move |a| a.disc_chip = n as u8);
        theme::chip_btn(label, selected == n, select)
    });
    let cards = rows.iter().enumerate().map(|(n, &row)| {
        let album = &albums[row];
        let line = match (n, selected) {
            (0, 0) => format!("Latest Release{DOT}{}", release_kind(album).0),
            _ => year_kind(album),
        };
        album_card(app, album, line)
    });
    let chips = container(Row::with_children(chips).spacing(8));
    let cards = container(Row::with_children(cards));
    let all = format!("discography:{id}:{}", GROUPS[selected].0);
    let shelf = column![
        heading("Discography", Some(all)),
        chips.padding([0.0, PAD]),
        cards.padding(Padding::from([0, 12]).top(4))
    ];
    shelf.spacing(14).into()
}

fn about_card<'a>(app: &'a App, artist: &'a Artist, biography: &str) -> El<'a> {
    let width = about_w(app);
    let photo = app.image(&about_key(app, artist), 640).map(|handle| {
        let photo = image(handle).width(width).height(ABOUT_HEIGHT);
        photo.border_radius(8.0).content_fit(ContentFit::Fill)
    });
    let shadow = gradient::Linear::new(PI)
        .add_stop(0.0, CLEAR)
        .add_stop(1.0, BG.scale_alpha(0.7));
    let shadow = container(Space::new()).style(fill(shadow, 8.0));
    let plays = fmt_n(artist.play_count as usize);
    let plays = (artist.play_count > 0).then(|| bold(format!("{plays} plays"), 16.0));
    let biography = container(txt(plain(biography), 16.0)).max_height(63.0);
    let lines = column![plays, biography.clip(true)].spacing(8);
    let lines = container(container(lines).padding(40).max_width(672));
    let card = stack![
        theme::block(width, ABOUT_HEIGHT, theme::MENU, 8.0),
        photo,
        shadow.width(width).height(ABOUT_HEIGHT),
        lines.width(width).align_bottom(ABOUT_HEIGHT)
    ];
    let card = btn(card, Message::Modal(artist.id.clone(), ARTIST_DETAILS));
    let card = container(card).padding([0.0, PAD]);
    column![heading("About", None), card].spacing(8).into()
}

pub(super) fn artist(app: &App) -> Option<El<'_>> {
    let (artist, albums) = app.data::<ArtistPage>(&app.route)?;
    let id = &app.route["artist:".len()..];
    let songs = app.data::<Vec<Song>>(&format!("top:{id}"));
    let songs = songs.map_or(&[][..], |songs| songs);
    let info = app.data::<Info>(&format!("info:{id}"));
    let columns = app.grid().0;
    let latest = albums.first().filter(|_| latest_parts(app) >= 6.0);
    let popular = (!songs.is_empty()).then(|| popular(app, songs, latest));
    let releases = (!albums.is_empty()).then(|| releases_shelf(app, id, albums));
    let similar = info.into_iter().flat_map(|i| &i.similar).take(columns);
    let similar = similar.map(|a| artist_card(app, a));
    let appears = app.data::<Vec<Album>>(&format!("appears:{id}"));
    let appears = appears.into_iter().flatten().take(columns);
    let appears = appears.map(|a| album_card(app, a, year_kind(a)));
    let about = info.map(|i| &*i.biography).filter(|b| !b.is_empty());
    let body = column![
        popular,
        releases,
        shelf("Similar artists", None, similar),
        shelf("Appears On", None, appears),
        about.map(|biography| about_card(app, artist, biography))
    ];
    let body = body.spacing(40).padding(padding::bottom(PAD * 2.0));
    let counts = [(artist.album_count, "album"), (artist.song_count, "song")];
    let counts = counts.into_iter().filter(|(count, _)| *count > 0);
    let counts: Vec<_> = counts.map(|(count, word)| plural(count, word)).collect();
    let banner = banner(app);
    let page = Page {
        art: match banner {
            Some(_) => Space::new().into(),
            None => cover(app, &artist.cover, art_px(app), true),
        },
        kind: "",
        title: &artist.name,
        meta: sub(counts.join(DOT), 14.0).color(TEXT).into(),
        color: head_color(app, banner.as_deref().unwrap_or(&artist.cover)),
        tools: vec![
            follow_btn(app, &artist.id, artist.starred),
            dots(MenuKind::Artist(artist.clone())),
        ],
    };
    Some(super::page(app, page, body.into()))
}

fn about_w(app: &App) -> f32 {
    ((2.0 * (app.main_w() - 2.0 * PAD) - 24.0) / 3.0).max(372.0)
}

fn about_key(app: &App, artist: &Artist) -> String {
    format!("b{}:{}", (about_w(app) / 51.6).round(), artist.cover)
}
