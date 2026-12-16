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

type Visible<'a> = (Vec<LibRow<'a>>, usize, std::ops::Range<usize>);

fn lib_rows<'a>(app: &'a App, find: &str, pin_count: usize) -> Option<Visible<'a>> {
    let (_, data) = app.cache.get("lib")?;
    let lib = data.downcast_ref::<Lib>()?;
    if app.pending.contains("home#0") && !app.cache.contains_key("home") {
        return None;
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
        let pin = |&i: &usize| {
            let row = Some((row(i).kind, row(i).id));
            pins.iter().position(|p| p.split_once(':') == row)
        };
        if !pins.is_empty() {
            order.sort_by_cached_key(|i| pin(i).unwrap_or(usize::MAX));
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
    let rows = order[range.clone()].iter().copied().map(row).collect();
    Some((rows, total, range))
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
    let glyph = either(plays, icon::PAUSE, icon::PLAY);
    let message = either(plays, Message::Toggle, Message::PlayPage(route.into(), 0));
    if !matches!(app.lib_layout().0, SMALL_GRID | GRID) {
        let radius = either(route.starts_with("artist:"), 24.0, 4.0);
        return shade(icon(glyph, 20.0), 48.0, radius, message);
    }
    let size = art_size(app);
    let glyph = icon(glyph, 16.0).color(BG).center();
    let play = grow(square(glyph, 40.0, theme::accent(), message), 1.0);
    let play = container(play).align_right(size).align_bottom(size);
    play.padding(8).into()
}

fn lib_item<'a>(app: &App, art: El<'a>, title: &'a str, line: String, route: String) -> El<'a> {
    let (width, mini, view) = (
        app.library_width(),
        app.library_is_narrow(),
        app.lib_layout().0,
    );
    let tag = format!("lib:{route}");
    let is_current = app.current_song().is_some() && is_within(&app.queue_page, &route);
    let color = either(is_current, ACCENT, TEXT);
    let plays = is_current && app.playing;
    let playable = !matches!(route.as_str(), "folders" | "radio");
    let play = (playable && hovered(app, &tag)).then(|| play_cover(app, &route, plays));
    let art = stack![art, play];
    let speaker = plays.then(|| icon(icon::VOL2, 16.0).color(ACCENT));
    let pinned = route == "liked" || app.cfg.settings.pins.contains(&route);
    let name = |width: f32, size: f32| ell(title, width, size, Medium).color(color);
    let lines = |width: f32, line: String| {
        let pin = pinned.then(|| theme::filled(theme::fill::PIN, 12.0).color(ACCENT));
        let room = width - either(pinned, 16.0, 0.0);
        down![2; name(width, 16.0), across![4; pin, ell(line, room, 14.0, Normal).color(SUB)]]
    };
    let (body, padding) = match view {
        _ if mini => (row![art], Padding::from([8, 4])),
        SMALL_GRID => (row![art], 4.into()),
        COMPACT => {
            let kind = line.split(DOT).next().unwrap_or_default();
            let kind = sub(format!("{DOT}{kind}"), 14.0).width(Fill);
            (row![name(width - 160.0, 14.0), kind, speaker], 8.into())
        }
        GRID => (row![down![8; art, lines(art_size(app), line)]], 12.into()),
        _ => {
            let body = row![art, lines(width - 112.0, line).width(Fill), speaker];
            (body.spacing(12), 8.into())
        }
    };
    let shades = match is_within(&app.route, &route) {
        true => [0.1, 0.22, 0.3],
        false if app.menu_on(&route) => [0.1, 0.1, 0.3],
        false => [0.0, 0.05, 0.3],
    };
    let style = theme::btn(shades.map(tint), [TEXT; 3], 4.0);
    let open = Message::Nav(route.clone());
    let item = press(body.align_y(Center), padding, style, open);
    let item = mouse_area(item.width(Fill)).on_right_press(Message::LibraryMenu(route));
    track_hover(item, tag, Some("lib")).into()
}

fn lib_head(app: &App) -> El<'_> {
    let is_open = app.menu_is(&MenuKind::Create);
    let plus = icon(either(is_open, icon::X, icon::PLUS), 16.0);
    let style = theme::btn([ELEVATED, CHIP, CHIP], [TEXT; 3], 500.0);
    let create = open_menu(MenuKind::Create);
    let collapse = act(App::lib_collapse);
    if app.library_is_narrow() {
        let expand = icon(icon::LIBRARY, 24.0).center();
        let expand = square(expand, 40.0, theme::link(SUB), collapse);
        let expand = tip(expand, "Expand Your Library", Right);
        let plus = square(plus.center(), 36.0, style, create);
        let head = down![8; expand, tip(plus, "Create a playlist", Right)];
        return container(head.align_x(Center)).center_x(Fill).into();
    }
    let hot = app.hover.as_ref().is_some_and(|h| h.starts_with("lib"));
    let side = hot.then(|| icon(icon::SIDE, 16.0));
    let title = row![side, bold("Your Library", 16.0)].spacing(12);
    let title = btn(title.align_y(Center), collapse);
    let plus = row![plus, bold("Create", 14.0)].spacing(8);
    let plus = container(plus.align_y(Center)).center_y(36);
    let head = across![0;
        tip(title, "Collapse Your Library", Bottom), pages::spring(),
        tip(press(plus, [0, 16], style, create), "Create a playlist", Bottom)
    ];
    head.into()
}

fn lib_tools(app: &App) -> El<'_> {
    let closed = app.library_search.is_none();
    let flip = task(move |a| {
        a.library_search = closed.then(String::new);
        iced::Task::batch(closed.then(|| iced::widget::operation::focus("libfind")))
    });
    let top = |a: &mut App, find| {
        a.library_search = Some(find);
        a.lib_top()
    };
    let set_find = move |find: String| task(move |a| top(a, find.clone()));
    let search = tool_btn(icon(icon::SEARCH, 20.0), flip.clone());
    let find: El = match &app.library_search {
        None => tip(search, "Search in Your Library", Bottom),
        Some(find) => {
            let style = theme::input([CHIP; 2], [CHIP; 2], [0.0; 2], 4.0);
            let field = text_input("Search in Your Library", find).id("libfind");
            let field = field.on_input(set_find).on_submit(Message::Noop);
            let field = field.style(style).size(14).width(Fill);
            let field = field.line_height(theme::line_height(18.0));
            let field = field.padding(Padding::new(7.0).left(32).right(28));
            let close = container(icon_btn(icon::X, 14.0, flip)).align_right(Fill);
            let field = stack![field, search, close.center_y(Fill)];
            container(field).max_width(188).into()
        }
    };
    let settings = &app.cfg.settings;
    let glyph = pages::LIB_VIEWS[usize::from(app.lib_layout().0)];
    let label = pages::LIB_SORTS[usize::from(settings.lib_sort)];
    let order = picker(app, MenuKind::LibSort, label, glyph).padding([4, 8]);
    let order = tip(order, "Change the sort order", Bottom);
    across![8; find, closed.then(pages::spring), order]
        .width(Fill)
        .into()
}

fn lib_list(app: &App) -> El<'_> {
    let find = app.library_search.as_deref().unwrap_or("").to_lowercase();
    let (view, columns, _, height) = app.lib_layout();
    let size = art_size(app);
    let fits = |filters: &[u8], name| filters.contains(&app.lib_filter) && contains(name, &find);
    let pins = PINS
        .iter()
        .filter(|(filters, _, name, _)| fits(filters, name));
    let pin_count = pins.clone().count();
    let (rows, total, range) = lib_rows(app, &find, pin_count).unwrap_or_default();
    let at_top = range.start == 0;
    let pins = pins.filter(|_| at_top).map(|&(_, glyph, name, route)| {
        if route == "liked" {
            let count = app.data::<Lib>("lib").map_or(0, |l| l.songs.len() as u32);
            let line = format!("Playlist{DOT}{}", pages::plural(count, "song"));
            return lib_item(app, liked_art(size), name, line, route.into());
        }
        let (color, back) = either(route == "songs", (ACCENT, SONGS_BG), (SUB, ELEVATED));
        let art = art(size, icon(glyph, 0.0).color(color), back);
        lib_item(app, art, name, "Library".into(), route.into())
    });
    let rows = rows.into_iter().map(|row| {
        let line = match row.kind {
            "artist" => "Artist".into(),
            "album" => format!("Album{DOT}{}", row.owner),
            _ => format!("Playlist{DOT}{}", row.owner),
        };
        let art = match view {
            COMPACT => Space::new().into(),
            _ => cover(app, row.cover, size, row.kind == "artist"),
        };
        lib_item(app, art, row.name, line, format!("{}:{}", row.kind, row.id))
    });
    let above = either(at_top, 0, range.start + pin_count) / columns;
    let lines = (total + pin_count).div_ceil(columns);
    let below = lines - (range.end + pin_count).div_ceil(columns);
    let gap = |lines: usize| Space::new().height(lines as f32 * height);
    let mut list = down![0; gap(above)];
    let mut items = pins.chain(rows).peekable();
    while items.peek().is_some() {
        let cells = (0..columns).map(|_| container(items.next()).width(Fill).into());
        list = list.push(Row::with_children(cells));
    }
    let list = wrap(list.push(gap(below)), Mode::Rows(above));
    let (old_y, old_view) = app.lib_scroll;
    let line = move |y: f32| (y / height) as usize;
    let on_scroll = move |v: iced::widget::scrollable::Viewport| {
        let (y, view) = (v.absolute_offset().y, v.bounds().height);
        let moved = line(y) != line(old_y) || (view - old_view).abs() > 0.5;
        either(moved, act(move |a| a.lib_scroll = (y, view)), Message::Noop)
    };
    let list = scroll(list).id("library").height(Fill);
    list.on_scroll(on_scroll).into()
}

pub(super) fn lib_panel<'a>(app: &'a App) -> El<'a> {
    let mini = app.library_is_narrow();
    let full = |content: El<'a>| (!mini).then(|| container(content).padding([0, 8]));
    let chips = [(1, "Playlists"), (2, "Albums"), (3, "Artists")].map(|(filter, name)| {
        let flip = task(move |a| {
            a.lib_filter = either(a.lib_filter == filter, 0, filter);
            a.lib_top()
        });
        theme::chip_btn(name, app.lib_filter == filter, flip)
    });
    let chips = full(Row::with_children(chips).spacing(8).into());
    let head = container(lib_head(app)).padding(Padding::new(8.0).bottom(either(mini, 7, 4)));
    let head = down![12; head, chips, full(lib_tools(app))];
    let body = down![8; head, lib_list(app)].padding(8);
    let body = container(body).width(app.library_width()).height(Fill);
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
        let page = (std::time::Instant::now(), std::sync::Arc::new(lib) as _);
        app.cache.insert("lib".into(), page);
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
    let first = |app: &App, find: &str| lib_rows(app, find, 0).unwrap().0[0].name.to_string();
    assert_eq!(first(&app, ""), "z");
    app.cfg.settings.lib_sort = 1;
    assert_eq!(first(&app, ""), "a");
    app.cfg.settings.pins.push("album:z".into());
    assert_eq!(first(&app, ""), "z");
    assert_eq!(first(&app, "a"), "a");
    app.lib_filter = 3;
    assert!(lib_rows(&app, "", 0).unwrap().0.is_empty());
    app.lib_filter = 0;
    put(&mut app, Lib::default());
    assert!(lib_rows(&app, "", 0).unwrap().0.is_empty());
}
