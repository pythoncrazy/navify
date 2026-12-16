use iced::widget::column;

use super::*;

const COMPACT: u8 = 0;
const SMALL_GRID: u8 = 2;
const GRID: u8 = 3;

#[derive(Clone, Copy)]
struct LibRow<'a> {
    cover: &'a str,
    name: &'a str,
    kind: &'static str,
    id: &'a str,
    owner: &'a str,
}

struct Visible<'a> {
    rows: Vec<LibRow<'a>>,
    total: usize,
    range: std::ops::Range<usize>,
}

fn lib_rows<'a>(app: &'a App, find: &str, pin_count: usize) -> Visible<'a> {
    let none = Visible {
        rows: Vec::new(),
        total: 0,
        range: 0..0,
    };
    let Some((_, data)) = app.cache.get("lib") else {
        return none;
    };
    let Some(lib) = data.downcast_ref::<Lib>() else {
        return none;
    };
    if app.pending.contains("home#0") && !app.cache.contains_key("home") {
        return none;
    }
    let settings = &app.cfg.settings;
    let (filter, sort, pins) = (app.lib_filter, settings.lib_sort, &settings.pins);
    let albums = lib.playlists.len();
    let artists = albums + lib.albums.len();
    let end = artists + lib.artists.len();
    let row = |i: usize| {
        let (cover, name, kind, id, owner) = if i < albums {
            let p = &lib.playlists[i];
            (&p.cover, &*p.name, "playlist", &p.id, &*p.owner)
        } else if i < artists {
            let a = &lib.albums[i - albums];
            (&a.cover, &*a.name, "album", &a.id, &*a.artist)
        } else {
            let a = &lib.artists[i - artists];
            (&a.cover, &*a.name, "artist", &a.id, &*a.name)
        };
        LibRow {
            cover,
            name,
            kind,
            id,
            owner,
        }
    };
    let same = |(f, s, q, saved): &(u8, u8, String, Vec<String>)| {
        (*f, *s, q.as_str(), saved) == (filter, sort, find, pins)
    };
    let order = App::page_index(data, &app.sidebar, same, || {
        let range = match filter {
            1 => 0..albums,
            2 => albums..artists,
            3 => artists..end,
            _ => 0..end,
        };
        let mut order: Vec<_> = range.filter(|&i| contains(row(i).name, find)).collect();
        match sort {
            1 => order.sort_by_cached_key(|&i| row(i).name.to_lowercase()),
            2 => order.sort_by_cached_key(|&i| {
                let row = row(i);
                (row.owner.to_lowercase(), row.name.to_lowercase())
            }),
            _ => {}
        }
        if !pins.is_empty() {
            order.sort_by_cached_key(|&i| {
                let row = Some((row(i).kind, row(i).id));
                let pin = pins.iter().position(|p| p.split_once(':') == row);
                pin.unwrap_or(usize::MAX)
            });
        }
        ((filter, sort, find.into(), pins.clone()), order)
    });
    let ((offset, view), (_, columns, _, height)) = (app.lib_scroll, app.lib_layout());
    let total = order.len();
    let shown = (view.max(600.0) / height) as usize;
    let last = (total + pin_count).div_ceil(columns).saturating_sub(shown);
    let first = ((offset / height) as usize).min(last);
    let at = |line: usize| (line * columns).saturating_sub(pin_count).min(total);
    let range = at(first.saturating_sub(4))..at(first + shown + 8);
    Visible {
        rows: order[range.clone()].iter().copied().map(row).collect(),
        total,
        range,
    }
}

const PINS: [(&[u8], char, &str, &str); 6] = [
    (&[0, 1], icon::MUSIC, "Liked Songs", "liked"),
    (&[0], icon::MUSIC, "Songs", "songs"),
    (&[2], icon::ALBUM, "All albums", "albums"),
    (&[3], icon::USER, "All artists", "artists"),
    (&[0], icon::FOLDER, "Folders", "folders"),
    (&[0], icon::RADIO, "Radio stations", "radio"),
];

fn is_within(route: &str, parent: &str) -> bool {
    let rest = route.strip_prefix(parent);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
}

fn art_size(app: &App) -> f32 {
    match app.lib_layout() {
        (SMALL_GRID, _, width, _) => width - 8.0,
        (GRID, _, width, _) => width - 24.0,
        _ => 48.0,
    }
}

fn play_cover<'a>(app: &App, route: &str, plays: bool) -> El<'a> {
    let (glyph, message) = match plays {
        true => (icon::PAUSE, Message::Toggle),
        false => (icon::PLAY, Message::PlayCtx(route.into(), 0)),
    };
    if !matches!(app.lib_layout().0, SMALL_GRID | GRID) {
        let round = route.starts_with("artist:");
        return shade(glyph, if round { 24.0 } else { 4.0 }, message);
    }
    let size = art_size(app);
    let play = theme::square(icon(glyph, 16.0).color(BG).center(), 40.0);
    let play = grow(play.style(theme::accent).on_press(message), 1.0);
    let play = container(play).align_right(size).align_bottom(size);
    play.padding(8).into()
}

fn lib_item<'a>(
    app: &'a App,
    art: El<'a>,
    title: &'a str,
    line: Cow<'a, str>,
    route: String,
) -> El<'a> {
    let (width, mini, view) = (app.lib_w(), app.lib_mini(), app.lib_layout().0);
    let tag = format!("lib:{route}");
    let is_current = app.current_song().is_some() && is_within(&app.ctx, &route);
    let color = if is_current { ACCENT } else { TEXT };
    let plays = is_current && app.playing;
    let playable = !matches!(route.as_str(), "folders" | "radio");
    let play = (playable && hovered(app, &tag)).then(|| play_cover(app, &route, plays));
    let art: El = match play {
        Some(play) => stack![art, play].into(),
        None => art,
    };
    let speaker = plays.then(|| icon(icon::VOL2, 16.0).color(ACCENT));
    let pinned = route == "liked" || app.cfg.settings.pins.contains(&route);
    let name = |width: f32, size: f32| ell(title, width, size, Medium).color(color);
    let lines = |width: f32, line: Cow<'a, str>| {
        let pin = pinned.then(|| theme::filled(theme::fill::PIN, 12.0).color(ACCENT));
        let room = if pinned { width - 16.0 } else { width };
        let line = row![pin, ell(line, room, 14.0, Normal).color(SUB)];
        column![name(width, 16.0), line.spacing(4).align_y(Center)].spacing(2)
    };
    let body = match view {
        _ if mini => art,
        SMALL_GRID => art,
        COMPACT => {
            let kind = line.split(DOT).next().unwrap_or_default();
            let kind = sub(format!("{DOT}{kind}"), 14.0).width(Fill);
            let body = row![name(width - 160.0, 14.0), kind, speaker];
            body.align_y(Center).into()
        }
        GRID => column![art, lines(art_size(app), line)].spacing(8).into(),
        _ => {
            let body = row![art, lines(width - 112.0, line).width(Fill), speaker];
            body.spacing(12).align_y(Center).into()
        }
    };
    let padding = match view {
        _ if mini => Padding::from([8, 4]),
        SMALL_GRID => 4.into(),
        GRID => 12.into(),
        _ => 8.into(),
    };
    let shades = if is_within(&app.route, &route) {
        [0.1, 0.22, 0.3]
    } else if app.menu_on(&route) {
        [0.1, 0.1, 0.3]
    } else {
        [0.0, 0.05, 0.3]
    };
    let item = button(body)
        .padding(padding)
        .width(Fill)
        .style(theme::btn(shades.map(tint), [TEXT; 3], 4.0))
        .on_press(Message::Nav(route.clone()));
    let item = mouse_area(item).on_right_press(Message::LibMenu(route));
    track_hover(item, tag, Some("lib")).into()
}

fn lib_head(app: &App) -> El<'_> {
    let is_open = app.menu_is(&MenuKind::Create);
    let plus = icon(if is_open { icon::X } else { icon::PLUS }, 16.0);
    let style = theme::btn([ELEVATED, CHIP, CHIP], [TEXT; 3], 500.0);
    let create = open_menu(MenuKind::Create);
    let collapse = act(App::lib_collapse);
    if app.lib_mini() {
        let expand = theme::square(icon(icon::LIBRARY, 24.0).center(), 40.0);
        let expand = expand.style(theme::link(SUB)).on_press(collapse);
        let plus = theme::square(plus.center(), 36.0).style(style);
        let head = column![
            tip(expand, "Expand Your Library", Right),
            tip(plus.on_press(create), "Create a playlist", Right)
        ];
        let head = head.spacing(8).align_x(Center);
        return container(head).center_x(Fill).into();
    }
    let hot = app.hover.as_ref().is_some_and(|h| h.starts_with("lib"));
    let side = hot.then(|| icon(icon::SIDE, 16.0));
    let title = row![side, bold("Your Library", 16.0)].spacing(12);
    let title = btn(title.align_y(Center), collapse);
    let plus = row![plus, bold("Create", 14.0)].spacing(8);
    let plus = container(plus.align_y(Center)).center_y(36);
    let plus = button(plus).padding([0, 16]).style(style);
    let head = row![
        tip(title, "Collapse Your Library", Bottom),
        Space::new().width(Fill),
        tip(plus.on_press(create), "Create a playlist", Bottom)
    ];
    head.align_y(Center).into()
}

fn lib_tools(app: &App) -> El<'_> {
    let closed = app.lib_find.is_none();
    let flip = task(move |a| {
        a.lib_find = closed.then(String::new);
        iced::Task::batch(closed.then(|| iced::widget::operation::focus("libfind")))
    });
    let search = tool_btn(icon(icon::SEARCH, 20.0), flip.clone());
    let find: El = match &app.lib_find {
        None => tip(search, "Search in Your Library", Bottom),
        Some(find) => {
            let field = text_input("Search in Your Library", find)
                .id("libfind")
                .on_input(|find| {
                    task(move |a| {
                        a.lib_find = Some(find.clone());
                        a.lib_top()
                    })
                })
                .on_submit(Message::Noop)
                .style(theme::input([CHIP; 2], [CHIP; 2], [0.0; 2], 4.0))
                .size(14)
                .line_height(theme::line_height(18.0))
                .padding(Padding::new(7.0).left(32).right(28))
                .width(Fill);
            let close = container(icon_btn(icon::X, 14.0, flip)).align_right(Fill);
            let field = stack![field, search, close.center_y(Fill)];
            container(field).max_width(188).into()
        }
    };
    let settings = &app.cfg.settings;
    let glyph = pages::LIB_VIEWS[usize::from(app.lib_layout().0)];
    let label = pages::LIB_SORTS[usize::from(settings.lib_sort)];
    let order = picker(app, MenuKind::LibSort, label, glyph).padding([4, 8]);
    let gap = closed.then(|| Space::new().width(Fill));
    let tools = row![find, gap, tip(order, "Change the sort order", Bottom)];
    tools.spacing(8).align_y(Center).width(Fill).into()
}

fn lib_list(app: &App) -> El<'_> {
    let find = app.lib_find.as_deref().unwrap_or("").to_lowercase();
    let (view, columns, _, height) = app.lib_layout();
    let size = art_size(app);
    let pins = PINS
        .iter()
        .filter(|(filters, _, name, _)| filters.contains(&app.lib_filter) && contains(name, &find));
    let pin_count = pins.clone().count();
    let visible = lib_rows(app, &find, pin_count);
    let at_top = visible.range.start == 0;
    let pins = pins.filter(|_| at_top).map(|&(_, glyph, name, route)| {
        let glyph = icon(glyph, 0.0);
        let (art, line) = match route {
            "liked" => {
                let count = app.data::<Lib>("lib").map_or(0, |l| l.songs.len() as u32);
                let count = pages::plural(count, "song");
                (liked_art(size), format!("Playlist{DOT}{count}").into())
            }
            "songs" => (art(size, glyph.color(ACCENT), SONGS_BG), "Library".into()),
            _ => (art(size, glyph.color(SUB), ELEVATED), "Library".into()),
        };
        lib_item(app, art, name, line, route.into())
    });
    let rows = visible.rows.into_iter().map(|row| {
        let line = match row.kind {
            "artist" => "Artist".into(),
            "album" => format!("Album{DOT}{}", row.owner).into(),
            _ => format!("Playlist{DOT}{}", row.owner).into(),
        };
        let art = match view {
            COMPACT => Space::new().into(),
            _ => cover(app, row.cover, size, row.kind == "artist"),
        };
        lib_item(app, art, row.name, line, format!("{}:{}", row.kind, row.id))
    });
    let first = if at_top {
        0
    } else {
        visible.range.start + pin_count
    };
    let above = first / columns;
    let lines = (visible.total + pin_count).div_ceil(columns);
    let below = lines - (visible.range.end + pin_count).div_ceil(columns);
    let gap = |lines: usize| Space::new().height(lines as f32 * height);
    let mut list = column![gap(above)];
    let mut items = pins.chain(rows).peekable();
    while items.peek().is_some() {
        let cells = items
            .by_ref()
            .map(Some)
            .chain(std::iter::repeat_with(|| None));
        let cells = cells.take(columns);
        let cells = cells.map(|item| match item {
            Some(item) => container(item).width(Fill).into(),
            None => Space::new().width(Fill).into(),
        });
        list = list.push(Row::with_children(cells));
    }
    let list = virtual_rows(list.push(gap(below)), above);
    let (old_y, old_view) = app.lib_scroll;
    let line = move |y: f32| (y / height) as usize;
    let list = scroll(list).id("library").height(Fill).on_scroll(move |v| {
        let (y, view) = (v.absolute_offset().y, v.bounds().height);
        match line(y) != line(old_y) || (view - old_view).abs() > 0.5 {
            true => act(move |a| a.lib_scroll = (y, view)),
            false => Message::Noop,
        }
    });
    list.into()
}

pub(super) fn lib_panel<'a>(app: &'a App) -> El<'a> {
    let mini = app.lib_mini();
    let full = |content: El<'a>| (!mini).then(|| container(content).padding([0, 8]));
    let chips = [(1, "Playlists"), (2, "Albums"), (3, "Artists")].map(|(filter, name)| {
        let flip = task(move |a| {
            a.lib_filter = if a.lib_filter == filter { 0 } else { filter };
            a.lib_top()
        });
        theme::chip_btn(name, app.lib_filter == filter, flip)
    });
    let chips = full(Row::with_children(chips).spacing(8).into());
    let head = container(lib_head(app));
    let head = head.padding(Padding::new(8.0).bottom(if mini { 3 } else { 4 }));
    let list = column![full(lib_tools(app)), lib_list(app)].spacing(8);
    let body = column![head, chips, list].spacing(12).padding(8);
    let body = container(body).width(app.lib_w()).height(Fill);
    let enter = act(|a| {
        let inside = a.hover.take().filter(|h| h.starts_with("lib"));
        a.hover = inside.or(Some("lib".into()));
    });
    let exit = act(|a| a.hover = a.hover.take().filter(|h| !h.starts_with("lib")));
    mouse_area(body).on_enter(enter).on_exit(exit).into()
}

#[cfg(test)]
#[test]
fn sidebar_caches_sorted_filtered_rows() {
    let mut app = App::default();
    let put = |app: &mut App, lib: Lib| {
        let now = std::time::Instant::now();
        app.cache
            .insert("lib".into(), (now, std::sync::Arc::new(lib)));
    };
    let albums = ["z", "a"].map(|name| Album {
        id: name.into(),
        name: name.into(),
        ..Default::default()
    });
    let lib = Lib {
        albums: albums.into(),
        ..Default::default()
    };
    put(&mut app, lib);
    let first = |app: &App, find: &str| lib_rows(app, find, 0).rows[0].name.to_string();
    assert_eq!(first(&app, ""), "z");
    app.cfg.settings.lib_sort = 1;
    assert_eq!(first(&app, ""), "a");
    app.cfg.settings.pins.push("album:z".into());
    assert_eq!(first(&app, ""), "z");
    assert_eq!(first(&app, "a"), "a");
    app.lib_filter = 3;
    assert!(lib_rows(&app, "", 0).rows.is_empty());
    app.lib_filter = 0;
    put(&mut app, Lib::default());
    assert!(lib_rows(&app, "", 0).rows.is_empty());
}
