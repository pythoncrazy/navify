use super::*;
use crate::app::catalog;

const COMPACT: u8 = 0;
const SMALL_GRID: u8 = 2;
const GRID: u8 = 3;

type LibRow<'a> = (&'a str, &'a str, &'static str, &'a str, &'a str);

fn lib_row(lib: &Lib, i: usize) -> LibRow<'_> {
    let (albums, artists) = (lib.playlists.len(), lib.playlists.len() + lib.albums.len());
    if i < albums {
        let p = &lib.playlists[i];
        (&p.cover, &p.name, "playlist", &p.id, &p.owner)
    } else if i < artists {
        let a = &lib.albums[i - albums];
        (&a.cover, &a.name, "album", &a.id, &a.artist)
    } else {
        let a = &lib.artists[i - artists];
        (&a.cover, &a.name, "artist", &a.id, &a.name)
    }
}

fn lib_order<'a>(app: &'a App, find: &str) -> Option<(&'a Lib, std::sync::Arc<Vec<u32>>)> {
    let data = app.pages.get("lib")?;
    let lib = data.downcast_ref::<Lib>()?;
    if app.pages.is_loading("home") && !app.pages.cache.contains_key("home") {
        return None;
    }
    let settings = &app.cfg.settings;
    let (filter, sort, pins) = (app.lib_filter, settings.lib_sort, &settings.pins);
    let albums = lib.playlists.len();
    let artists = albums + lib.albums.len();
    let end = artists + lib.artists.len();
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
        let mut order: Vec<_> = range
            .map(|i| u32::try_from(i).expect("library row"))
            .collect();
        let row = |i: u32| lib_row(lib, i as usize);
        if !find.is_empty() {
            order.retain(|&i| crate::api::fold(row(i).1).contains(find));
        }
        if sort > 0 {
            let rows: Vec<_> = (0..end).map(|i| lib_row(lib, i)).collect();
            order = catalog::by_text(&rows, order, |r| (r.1, r.2 != "playlist"));
            if sort == 2 {
                order = catalog::by_text(&rows, order, |r| (r.4, r.2 != "playlist"));
            }
        }
        if !pins.is_empty() {
            order.sort_by_cached_key(|&i| {
                let (_, _, kind, id, _) = row(i);
                let pin = |p: &String| p.split_once(':') == Some((kind, id));
                pins.iter().position(pin).unwrap_or(usize::MAX)
            });
        }
        ((filter, sort, find.into(), pins.clone()), order)
    });
    Some((lib, order))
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

fn play_cover<'a>(app: &App, route: &str, current: bool, plays: bool) -> El<'a> {
    let glyph = either(plays, icon::PAUSE, icon::PLAY);
    let message = pages::play_message(current, route);
    if !matches!(app.lib_layout().0, SMALL_GRID | GRID) {
        let radius = either(route.starts_with("artist:"), 24.0, 4.0);
        return shade(icon(glyph, 20.0), 48.0, radius, message);
    }
    let size = art_size(app);
    let glyph = icon(glyph, 16.0).color(BG).center();
    let play = grow(square(glyph, 40.0, theme::accent(1.0), message), 1.0);
    let play = container(play).align_right(size).align_bottom(size);
    play.padding(8).into()
}

fn lib_item<'a>(app: &App, art: El<'a>, title: &'a str, line: String, route: String) -> El<'a> {
    let (width, view) = (app.library_width(), app.lib_layout().0);
    let tag = format!("lib:{route}");
    let is_current = app.current_song().is_some() && is_within(&app.source.page, &route);
    let color = either(is_current, ACCENT, TEXT);
    let plays = is_current && app.playing;
    let playable = !matches!(route.as_str(), "albums" | "artists" | "folders" | "radio");
    let play = (playable && hovered(app, &tag)).then(|| play_cover(app, &route, is_current, plays));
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
        _ if app.library_is_narrow() => (row![art], Padding::from([8, 4])),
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
    let item = track_hover(item, tag);
    if app.library_is_narrow() {
        tip(item, title, Right)
    } else {
        item.into()
    }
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
    let title = btn(across![12; side, bold("Your Library", 16.0)], collapse);
    let plus = container(across![8; plus, bold("Create", 14.0)]).center_y(36);
    let head = across![0;
        tip(title, "Collapse Your Library", Bottom), horizontal(),
        tip(press(plus, [0, 16], style, create), "Create a playlist", Bottom)
    ];
    head.into()
}

fn lib_tools(app: &App) -> El<'_> {
    let closed = app.search.library.is_none();
    let flip = task(move |a| {
        a.search.library = closed.then(String::new);
        iced::Task::batch(closed.then(|| iced::widget::operation::focus("libfind")))
    });
    let top = |a: &mut App, find| {
        a.search.library = Some(find);
        a.lib_top()
    };
    let set_find = move |find: String| task(move |a| top(a, find.clone()));
    let search = tool_btn(icon(icon::SEARCH, 20.0), flip.clone());
    let find: El = match &app.search.library {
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
    let glyph = pages::LIB_VIEWS[usize::from(app.lib_layout().0)];
    let label = pages::LIB_SORTS[usize::from(app.cfg.settings.lib_sort)];
    let order = picker(app, MenuKind::LibSort, label, glyph).padding([4, 8]);
    across![8; find, closed.then(horizontal), tip(order, "Change the sort order", Bottom)]
        .width(Fill)
        .into()
}

fn lib_list(app: &App) -> El<'_> {
    let typed = app.search.library.as_deref();
    let typed = typed.filter(|t| !t.is_empty() && !app.library_is_narrow());
    let find = crate::api::fold(typed.unwrap_or(""));
    let (view, columns, _, height) = app.lib_layout();
    let size = art_size(app);
    let fits = |filters: &[u8], name| {
        filters.contains(&app.lib_filter)
            && (find.is_empty() || crate::api::fold(name).contains(&find))
    };
    let pins: Vec<_> = PINS.iter().filter(|pin| fits(pin.0, pin.2)).collect();
    let (lib, order) = lib_order(app, &find).unzip();
    let order = order.unwrap_or_default();
    let item = |n: usize| {
        let Some(&&(_, glyph, name, route)) = pins.get(n) else {
            let lib = lib.expect("the order comes from the library");
            let (art, name, kind, id, owner) = lib_row(lib, order[n - pins.len()] as usize);
            let line = match kind {
                "artist" => "Artist".into(),
                "album" => format!("Album{DOT}{owner}"),
                _ => format!("Playlist{DOT}{owner}"),
            };
            let art = match view {
                COMPACT => Space::new().into(),
                _ => cover(app, art, size, kind == "artist"),
            };
            return lib_item(app, art, name, line, format!("{kind}:{id}"));
        };
        if route == "liked" {
            let count = app.data::<Lib>("lib").map_or(0, |l| l.songs.len() as u32);
            let line = format!("Playlist{DOT}{}", pages::plural(count, "song"));
            return lib_item(app, liked_art(size), name, line, route.into());
        }
        let (color, back) = either(route == "songs", (ACCENT, SONGS_BG), (SUB, ELEVATED));
        let art = art(size, icon(glyph, 0.0).color(color), back);
        lib_item(app, art, name, "Library".into(), route.into())
    };
    let total = pins.len() + order.len();
    if let Some(typed) = typed.filter(|_| total == 0 && lib.is_some()) {
        let none = format!("No item in Your Library matches \u{201c}{typed}\u{201d}.");
        return container(sub(none, 14.0)).padding(8).into();
    }
    let shown = (app.lib_scroll.get(), app.view_size().1);
    let list = pages::long_list(shown, height, total.div_ceil(columns), 6, |line| {
        let cells = (line * columns..(line + 1) * columns).map(|n| (n < total).then(|| item(n)));
        Row::with_children(cells.map(|cell| container(cell).width(Fill).into())).into()
    });
    let list = stepped(list, "library", &app.lib_scroll, height);
    list.height(Fill).into()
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
    let body = down![8; down![12; head, chips, full(lib_tools(app))], lib_list(app)].padding(8);
    let body = container(body).width(app.library_width()).height(Fill);
    let enter = act(|a| {
        let inside = a.hover.take().filter(|h| h.starts_with("lib"));
        a.hover = inside.or(Some("lib".into()));
    });
    let exit = act(|a| a.hover = a.hover.take().filter(|h| !h.starts_with("lib")));
    mouse_area(body).on_enter(enter).on_exit(exit).into()
}

#[cfg(test)]
mod tests;
