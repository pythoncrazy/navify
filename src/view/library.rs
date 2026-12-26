use super::*;
use crate::app::catalog;

const COMPACT: u8 = 0;
const SMALL_GRID: u8 = 2;
const GRID: u8 = 3;

type LibRow<'a> = (&'a str, &'a str, &'static str, &'a str, &'a str);

fn lib_row(lib: &Lib, i: usize) -> LibRow<'_> {
    if let Some(p) = lib.playlists.get(i) {
        (&p.cover, &p.name, "playlist", &p.id, &p.owner)
    } else if let Some(a) = lib.albums.get(i - lib.playlists.len()) {
        (&a.cover, &a.name, "album", &a.id, &a.artist)
    } else {
        let a = &lib.artists[i - lib.playlists.len() - lib.albums.len()];
        (&a.cover, &a.name, "artist", &a.id, &a.name)
    }
}

fn lib_order<'a>(app: &'a App, find: &str) -> Option<(&'a Lib, std::sync::Arc<Vec<u32>>)> {
    let data = app.pages.get("lib")?;
    let lib = data.downcast_ref::<Lib>()?;
    (!app.pages.is_loading("home") || app.pages.cache.contains_key("home")).then_some(())?;
    let settings = &app.cfg.settings;
    let (filter, sort, pins) = (app.lib_filter, settings.lib_sort, &settings.pins);
    let (albums, artists) = (lib.playlists.len(), lib.playlists.len() + lib.albums.len());
    let end = artists + lib.artists.len();
    let same = |(f, s, q, saved): &(u8, u8, String, Vec<String>)| {
        (*f, *s, q.as_str(), saved) == (filter, sort, find, pins)
    };
    let order = App::page_index(data, &app.sidebar, same, || {
        let ranges = [0..end, 0..albums, albums..artists, artists..end];
        let range = ranges.get(usize::from(filter)).cloned().unwrap_or(0..end);
        let mut order: Vec<_> = range.map(|i| i as u32).collect();
        let row = |i: u32| lib_row(lib, i as usize);
        if !find.is_empty() {
            order.retain(|&i| crate::api::fold(row(i).1).contains(find));
        }
        for by_creator in (0..sort).map(|s| s == 1) {
            order = catalog::by_text_at(order, |i| {
                let r = lib_row(lib, i);
                (either(by_creator, r.4, r.1), r.2 != "playlist")
            });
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

fn lib_item<'a>(
    app: &'a App,
    (view, size): (u8, f32),
    art: El<'a>,
    title: &'a str,
    line: Cow<'a, str>,
    route: String,
) -> El<'a> {
    let (width, narrow) = (app.library_width(), app.library_is_narrow());
    let tag = format!("lib:{route}");
    let within = |r: &str| {
        let rest = r.strip_prefix(&route);
        rest.is_some_and(|s| s.is_empty() || s.starts_with(':'))
    };
    let is_current = app.current_song().is_some() && within(&app.source.page);
    let (color, plays) = (either(is_current, ACCENT, TEXT), is_current && app.playing);
    let playable = !matches!(route.as_str(), "albums" | "artists" | "folders" | "radio");
    let dragging = app.is_dragging_tracks();
    let over = hovered(app, &tag);
    let drop_target = dragging && over && app.owns_playlist(&route);
    let hot = !dragging && playable && over;
    let art = if matches!(view, SMALL_GRID | GRID) {
        let play = hot.then(|| {
            let glyph = icon(either(plays, icon::PAUSE, icon::PLAY), 16.0);
            let msg = pages::play_message(is_current, &route);
            let play = square(glyph.color(BG).center(), 40.0, theme::accent(1.0), msg);
            let play = container(grow(play, 1.0)).align_right(size);
            play.align_bottom(size).padding(8)
        });
        stack![art, play].into()
    } else {
        let round = route.starts_with("artist:");
        let over = hot.then(|| (plays, pages::play_message(is_current, &route)));
        cover_play(art, 48.0, round, over)
    };
    let speaker = plays.then(|| icon(icon::VOL2, 16.0).color(ACCENT));
    let pinned = route == "liked" || app.cfg.settings.pins.contains(&route);
    let name = |width: f32, size: f32| ell(title, width, size, Medium).color(color);
    let lines = |width: f32, line: Cow<'a, str>| {
        let pin = pinned.then(|| theme::filled(theme::fill::PIN, 14.0).color(ACCENT));
        let room = width - either(pinned, 18.0, 0.0);
        down![2; name(width, 16.0), across![4; pin, ell(line, room, 14.0, Normal).color(SUB)]]
    };
    let (body, padding, tip_line) = match view {
        _ if narrow => (row![art], Padding::from([8, 4]), Some(line)),
        SMALL_GRID => (row![art], 4.into(), None),
        COMPACT => {
            let kind = line.split(DOT).next().unwrap_or_default();
            let kind = sub(format!("{DOT}{kind}"), 14.0).width(Fill);
            (
                row![name(width - 160.0, 14.0), kind, speaker],
                8.into(),
                None,
            )
        }
        GRID => (row![down![8; art, lines(size, line)]], 12.into(), None),
        _ => {
            let line = row![art, lines(width - 112.0, line).width(Fill), speaker];
            (line.spacing(12), 8.into(), None)
        }
    };
    let item: El = if drop_target {
        let style = theme::bordered(ACCENT.scale_alpha(0.18), 6.0, ACCENT, 1.5);
        container(body.align_y(Center))
            .padding(padding)
            .width(Fill)
            .style(style)
            .into()
    } else {
        let shades = match within(&app.route) {
            true => [0.1, 0.22, 0.3],
            false if app.menu_on(&route) => [0.1, 0.1, 0.3],
            false => [0.0, 0.05, 0.3],
        };
        let style = theme::btn(shades.map(tint), [TEXT; 3], 6.0);
        press(
            body.align_y(Center),
            padding,
            style,
            Message::Nav(route.clone()),
        )
        .width(Fill)
        .into()
    };
    let menu = with(App::library_menu, route);
    let item = mouse_area(item).on_right_press(menu);
    let item = match dragging {
        true => item.interaction(either(
            drop_target,
            Interaction::Grabbing,
            Interaction::NotAllowed,
        )),
        false => item,
    };
    let item = track_hover(item, tag);
    match tip_line.filter(|_| !dragging) {
        Some(line) => {
            let head = ell(title, 280.0, 14.0, Bold)
                .color(color)
                .line_height(theme::line_height(20.0));
            let sub = ell(line, 280.0, 12.0, Normal)
                .color(SUB)
                .line_height(theme::line_height(16.0));
            let card = container(down![2; head, sub])
                .padding([6, 10])
                .style(fill(MENU, 4.0));
            tooltip(item, card, Right)
                .gap(8)
                .padding(0)
                .delay(Duration::from_millis(200))
                .into()
        }
        None => item.into(),
    }
}

fn lib_head(app: &App) -> El<'_> {
    let glyph = either(app.menu_is(&MenuKind::Create), icon::X, icon::PLUS);
    let plus = icon(glyph, 16.0).color(SUB);
    let style = theme::solid([ELEVATED, CHIP, CHIP], TEXT);
    let create = with(App::open_menu, MenuKind::Create);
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
    let title = title.padding(padding::left(4));
    let plus = container(across![8; plus, bold("Create", 14.0)]).center_y(36);
    let head = across![0;
        tip(title, "Collapse Your Library", Bottom), horizontal(),
        tip(press(plus, [0, 16], style, create), "Create a playlist", Bottom)
    ];
    head.into()
}

fn lib_list(app: &App) -> El<'_> {
    let narrow = app.library_is_narrow();
    let typed = app.search.library.as_deref();
    let typed = typed.filter(|t| !t.is_empty() && !narrow);
    let find = crate::api::fold(typed.unwrap_or(""));
    let (view, columns, col_w, height) = app.lib_layout();
    let size = match view {
        SMALL_GRID => col_w - 8.0,
        GRID => col_w - 24.0,
        _ => 48.0,
    };
    let radius = either(size <= 24.0, 2.0, either(size < 100.0, 4.0, 6.0));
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
            let line: Cow<'_, str> = match kind {
                "artist" => "Artist".into(),
                "album" if owner.is_empty() => "Album".into(),
                "album" => format!("Album{DOT}{owner}").into(),
                _ if owner.is_empty() => "Playlist".into(),
                _ => format!("Playlist{DOT}{owner}").into(),
            };
            let art = match view {
                COMPACT => Space::new().into(),
                _ => cover(app, art, size, kind == "artist"),
            };
            return lib_item(app, (view, size), art, name, line, format!("{kind}:{id}"));
        };
        if route == "liked" {
            let count = app.data::<Lib>("lib").map_or(0, |l| l.songs.len() as u32);
            let line = format!("Playlist{DOT}{}", pages::plural(count, "song")).into();
            let art = liked_art_r(size, radius);
            return lib_item(app, (view, size), art, name, line, route.into());
        }
        let (color, back) = either(route == "songs", (ACCENT, SONGS_BG), (SUB, ELEVATED));
        let art = art_r(size, icon(glyph, 0.0).color(color), back, radius);
        lib_item(app, (view, size), art, name, "Library".into(), route.into())
    };
    let total = pins.len() + order.len();
    if let Some(typed) = typed.filter(|_| total == 0 && lib.is_some()) {
        let none = format!("No item in Your Library matches \u{201c}{typed}\u{201d}.");
        return container(sub(none, 14.0)).padding(8).into();
    }
    let shown = (app.lib_scroll.get(), app.view_size().1);
    let row = |line| {
        let range = line * columns..(line + 1) * columns;
        let cells = range.map(|n| container((n < total).then(|| item(n))).width(Fill).into());
        Row::with_children(cells).into()
    };
    let list = pages::long_list(shown, height, total.div_ceil(columns), 4, narrow, row);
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
    let chips = full(theme::chips(chips).into());
    let open = |m| {
        let b = tool_btn(icon(icon::SEARCH, 17.5), m);
        tip(b, "Search in Your Library", Bottom)
    };
    let searching = app.search.library.is_some();
    let find = find_box(app, "Search in Your Library", "libfind", 188.0, open);
    let glyph = pages::LIB_VIEWS[usize::from(app.lib_layout().0)];
    let label = pages::LIB_SORTS[usize::from(app.cfg.settings.lib_sort)];
    let label = either(searching && app.library_width() < 360.0, "", label);
    let order = picker(app, MenuKind::LibSort, label, glyph).padding([4, 8]);
    let gap = (!searching).then(horizontal);
    let tools = across![8; find, gap, tip(order, "Change the sort order", Bottom)].width(Fill);
    let head = container(lib_head(app)).padding(Padding::new(8.0).bottom(either(mini, 7, 4)));
    let body = down![8; down![12; head, chips, full(tools.into())], lib_list(app)].padding(8);
    let body = container(body).width(app.library_width()).height(Fill);
    let enter = act(|a| {
        let inside = a.hover.take().filter(|h| h.starts_with("lib"));
        a.hover = inside.or(Some("lib".into()));
    });
    let exit = act(|a| a.hover = a.hover.take().filter(|h| !h.starts_with("lib")));
    mouse_area(body).on_enter(enter).on_exit(exit).into()
}
