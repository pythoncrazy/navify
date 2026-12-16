use super::*;
use iced::widget::column;

pub(super) type LibRow<'a> = (&'a str, &'a str, &'static str, &'a str, &'a str);
pub(super) fn lib_rows<'a>(
    app: &'a App,
    q: &str,
    k: usize,
) -> (Vec<LibRow<'a>>, usize, std::ops::Range<usize>) {
    let Some((_, data)) = app.cache.get("lib") else {
        return (vec![], 0, 0..0);
    };
    let Some(lib) = data.downcast_ref::<Lib>() else {
        return (vec![], 0, 0..0);
    };
    if app.pending.contains("home#0") && !app.cache.contains_key("home") {
        return (vec![], 0, 0..0);
    }
    let (filter, sort, pins) = (
        app.lib_filter,
        app.cfg.settings.lib_sort,
        &app.cfg.settings.pins,
    );
    let (p, b) = (lib.playlists.len(), lib.playlists.len() + lib.albums.len());
    let row = |i: usize| -> LibRow<'a> {
        if i < p {
            let t = &lib.playlists[i];
            (&t.cover, &t.name, "playlist", &t.id, &t.owner)
        } else if i < b {
            let t = &lib.albums[i - p];
            (&t.cover, &t.name, "album", &t.id, &t.artist)
        } else {
            let t = &lib.artists[i - b];
            (&t.cover, &t.name, "artist", &t.id, &t.name)
        }
    };
    let same = |(f, s, query, saved): &(u8, u8, String, Vec<String>)| {
        (*f, *s, query.as_str(), saved) == (filter, sort, q, pins)
    };
    let rows = App::page_index(data, &app.sidebar, same, || {
        let end = b + lib.artists.len();
        let range = match filter {
            1 => 0..p,
            2 => p..b,
            3 => b..end,
            _ => 0..end,
        };
        let mut order: Vec<_> = range.filter(|&i| contains(row(i).1, q)).collect();
        match sort {
            1 => order.sort_by_cached_key(|&i| row(i).1.to_lowercase()),
            2 => order.sort_by_cached_key(|&i| {
                let r = row(i);
                (r.4.to_lowercase(), r.1.to_lowercase())
            }),
            _ => {}
        }
        if !pins.is_empty() {
            order.sort_by_cached_key(|&i| {
                let r = row(i);
                pins.iter()
                    .position(|p| p.split_once(':') == Some((r.2, r.3)))
                    .unwrap_or(usize::MAX)
            });
        }
        ((filter, sort, q.into(), pins.clone()), order)
    });
    let ((off, view), (_, cols, _, h)) = (app.lib_scroll, app.lib_layout());
    let n = rows.len();
    let vis = (view.max(600.0) / h) as usize;
    let r0 = ((off / h) as usize).min((n + k).div_ceil(cols).saturating_sub(vis));
    let lo = r0.saturating_sub(4) * cols;
    let hi = (r0 + vis + 8) * cols;
    let span = lo.saturating_sub(k).min(n)..hi.saturating_sub(k).min(n);
    (
        rows[span.clone()].iter().copied().map(row).collect(),
        n,
        span,
    )
}

pub(super) const PINS: [(u8, char, bool, &str, &str); 6] = [
    (3, i::MUSIC, false, "Liked Songs", "liked"),
    (1, i::MUSIC, true, "Songs", "songs"),
    (4, i::ALBUM, false, "All albums", "albums"),
    (8, i::USER, false, "All artists", "artists"),
    (1, i::FOLDER, false, "Folders", "folders"),
    (1, i::RADIO, false, "Radio stations", "radio"),
];

pub(super) fn lib_panel<'a>(app: &'a App) -> El<'a> {
    let (w, f, mini) = (app.lib_w(), app.lib_filter, app.lib_mini());
    let q = app.lib_find.as_deref().unwrap_or("").to_lowercase();
    let hit = |name: &str| contains(name, &q);
    let (sort, (view, cols, lw, rh)) = (app.cfg.settings.lib_sort, app.lib_layout());
    let px = [48.0, 48.0, lw - 8.0, lw - 24.0][view as usize];
    let item = |art: El<'a>, title: &'a str, sub: Cow<'a, str>, route: String| -> El<'a> {
        let same =
            |r: &str| r == route || r.strip_prefix(&route).is_some_and(|s| s.starts_with(':'));
        let on = app.current_song().is_some() && !app.ctx.is_empty() && same(&app.ctx);
        let fg = if on { ACCENT } else { TEXT };
        let tag = format!("lib:{route}");
        let top: Option<El> = match route.as_str() {
            "folders" | "radio" => None,
            _ if app.hover.as_deref() != Some(tag.as_str()) => None,
            _ => Some({
                let live = on && app.playing;
                let g = [i::PLAY, i::PAUSE][usize::from(live)];
                let m = match live {
                    true => Message::Toggle,
                    false => Message::PlayCtx(route.clone(), 0),
                };
                match view > 1 {
                    true => {
                        let b = theme::sq(i(g, 16.0).color(BG).center(), 40.0);
                        let b = b.style(theme::accent).on_press(m);
                        let b = container(grow(b, 1.0)).align_right(px).align_bottom(px);
                        b.padding(8).into()
                    }
                    false => shade(g, [4.0, 24.0][usize::from(route.starts_with("artist:"))], m),
                }
            }),
        };
        let art: El = match top {
            Some(top) => stack![art, top].into(),
            None => art,
        };
        let live = (on && app.playing).then(|| i(i::VOL2, 16.0).color(ACCENT));
        let pinned = route == "liked" || app.cfg.settings.pins.contains(&route);
        let line = |w: f32, sub: Cow<'a, str>| {
            let pin = pinned.then(|| theme::filled(theme::fill::PIN, 12.0).color(ACCENT));
            let sub = theme::ell(sub, w - 16.0 * f32::from(u8::from(pinned)), 14.0, Normal);
            row![pin, sub.color(SUB)].spacing(4).align_y(Center)
        };
        let body = match (mini, view) {
            (true, _) | (_, 2) => art,
            (_, 0) => {
                let kind = sub.split(pages::DOT).next().unwrap_or_default().to_string();
                let name = theme::ell(title, w - 160.0, 14.0, Medium).color(fg);
                let kind = theme::sub(format!("{}{kind}", pages::DOT), 14.0).width(Fill);
                row![name, kind, live].align_y(Center).into()
            }
            (_, 3) => {
                let name = theme::ell(title, px, 16.0, Medium).color(fg);
                column![art, column![name, line(px, sub)].spacing(2)]
                    .spacing(8)
                    .into()
            }
            _ => {
                let name = theme::ell(title, w - 112.0, 16.0, Medium).color(fg);
                let lines = column![name, line(w - 112.0, sub)].spacing(2).width(Fill);
                row![art, lines, live].spacing(12).align_y(Center).into()
            }
        };
        let b = button(body).padding([8, 8, 4, 12][view as usize]);
        let b = if mini { b.padding([8, 4]) } else { b }.width(Fill);
        let [a, h] = match (same(&app.route), app.menu_on(&route)) {
            (true, _) => [0.1, 0.22],
            (_, true) => [0.1, 0.1],
            _ => [0.0, 0.05],
        };
        let t = theme::tint;
        let b = b.style(theme::btn([t(a), t(h), t(0.3)], [TEXT; 3], 4.0));
        let menu = Message::LibMenu(route.clone());
        let m = mouse_area(b.on_press(Message::Nav(route))).on_right_press(menu);
        hov(m, tag, Some("lib")).into()
    };
    let open = app.menu_is(&MenuKind::Create);
    let create = Message::Menu(Box::new(MenuKind::Create));
    let round = theme::btn([ELEVATED, CHIP, CHIP], [TEXT; 3], 500.0);
    let head: El = if mini {
        let b = theme::sq(i(i::LIBRARY, 24.0).center(), 40.0).style(theme::link(SUB));
        let b = b.on_press(act(App::lib_collapse));
        let plus = theme::sq(i([i::PLUS, i::X][usize::from(open)], 16.0).center(), 36.0);
        let plus = plus.style(round).on_press(create);
        let c = column![
            tip(b, "Expand Your Library", Right),
            tip(plus, "Create a playlist", Right)
        ];
        container(c.spacing(8).align_x(Center))
            .center_x(Fill)
            .into()
    } else {
        let side = app.hover.as_ref().filter(|h| h.starts_with("lib"));
        let side = side.map(|_| i(i::SIDE, 16.0));
        let title = row![side, bold("Your Library", 16.0)].spacing(12);
        let title = theme::link_btn(title.align_y(Center), TEXT, act(App::lib_collapse));
        let plus = row![
            i([i::PLUS, i::X][usize::from(open)], 16.0),
            bold("Create", 14.0)
        ];
        let plus = container(plus.spacing(8).align_y(Center)).center_y(36);
        let plus = button(plus).padding([0, 16]);
        let plus = plus.style(round).on_press(create);
        let plus = tip(plus, "Create a playlist", Bottom);
        let title = tip(title, "Collapse Your Library", Bottom);
        let r = row![title, Space::new().width(Fill), plus];
        r.align_y(Center).into()
    };
    let chips = [(1u8, "Playlists"), (2, "Albums"), (3, "Artists")].map(|(n, name)| {
        let m = task(move |a| {
            a.lib_filter = if a.lib_filter == n { 0 } else { n };
            a.lib_top()
        });
        theme::chip_btn(name, f == n, m)
    });
    let chips = Row::with_children(chips).spacing(8);
    let count = app.data::<Lib>("lib").map_or(0, |l| l.songs.len() as u32);
    let pins = PINS.iter().filter(|p| p.0 >> f & 1 == 1 && hit(p.3));
    let k = pins.clone().count();
    let (rows, n, span) = lib_rows(app, &q, k);
    let pins = pins
        .filter(|_| span.start == 0)
        .map(|&(_, c, green, t, r)| {
            let (bg, fg) = [(ELEVATED, SUB), (SONGS_BG, ACCENT)][usize::from(green)];
            let (liked, route) = (r == "liked", r.into());
            let pic = liked.then(|| liked_art(px));
            let pic = pic.unwrap_or_else(|| art(px, i(c, 0.0).color(fg), bg));
            let kind = match liked {
                true => format!("Playlist{}{}", pages::DOT, pages::plural(count, "song")).into(),
                false => "Library".into(),
            };
            item(pic, t, kind, route)
        });
    let lo = [span.start + k, 0][usize::from(span.start == 0)];
    let hi = span.end + k;
    let gap = |r: usize| Space::new().height(r as f32 * rh);
    let top = gap(lo / cols);
    let bottom = gap((n + k).div_ceil(cols) - hi.div_ceil(cols));
    let rows = rows.into_iter();
    let rows = rows.map(|(c, name, k, id, by)| {
        let s: Cow<str> = match k {
            "artist" => "Artist".into(),
            "album" => format!("Album{}{by}", pages::DOT).into(),
            _ => format!("Playlist{}{by}", pages::DOT).into(),
        };
        let pic = if view == 0 {
            Space::new().into()
        } else {
            cover(app, c, px, k == "artist")
        };
        item(pic, name, s, format!("{k}:{id}"))
    });
    let mut tiles = pins.chain(rows).peekable();
    let mut list = column![top];
    while tiles.peek().is_some() {
        let r = tiles.by_ref().take(cols);
        let r: Vec<El> = r.map(|t| container(t).width(Fill).into()).collect();
        let pad = (r.len()..cols).map(|_| Space::new().width(Fill).into());
        list = list.push(Row::with_children(r).extend(pad));
    }
    let list = vgap(list.push(bottom), lo / cols);
    let chips = (!mini).then(|| container(chips).padding([0, 8]));
    let open = app.lib_find.is_none();
    let find = task(move |a| {
        a.lib_find = open.then(String::new);
        iced::Task::batch(open.then(|| iced::widget::operation::focus("libfind")))
    });
    let x = tool_btn(i(i::SEARCH, 20.0), find.clone());
    let field: El = match &app.lib_find {
        None => tip(x, "Search in Your Library", Bottom),
        Some(v) => {
            let style = theme::input([CHIP, CHIP], [CHIP, CHIP], [0.0, 0.0], 4.0);
            let t = text_input("Search in Your Library", v).id("libfind");
            let t = t.size(14);
            let t = t.on_input(|v| {
                task(move |a| {
                    a.lib_find = Some(v.clone());
                    a.lib_top()
                })
            });
            let t = t.on_submit(Message::Noop).style(style);
            let t = t.line_height(text::LineHeight::Absolute(18.0.into()));
            let t = t.padding(iced::Padding::new(7.0).left(32).right(28));
            let t = t.width(Fill);
            let close = container(icon_btn(i::X, 14.0, find)).align_right(Fill);
            let close = close.center_y(Fill);
            container(stack![t, x, close]).max_width(188).into()
        }
    };
    let icon = pages::LIB_VIEWS[view as usize];
    let label = pages::LIB_SORTS[sort as usize];
    let order = picker(app, MenuKind::LibSort, label, icon).padding([4, 8]);
    let order = tip(order, "Change the sort order", Bottom);
    let gap = app.lib_find.is_none().then(|| Space::new().width(Fill));
    let tools = row![field].push(gap).push(order);
    let tools = tools.spacing(8).align_y(Center).width(Fill);
    let tools = (!mini).then(|| container(tools).padding([0, 8]));
    let (old_y, old_h) = app.lib_scroll;
    let list = scroll(list).id("library").height(Fill);
    let list = list.on_scroll(move |v| {
        let (y, h) = (v.absolute_offset().y, v.bounds().height);
        match (y / rh) as usize != (old_y / rh) as usize || (h - old_h).abs() > 0.5 {
            true => act(move |a| a.lib_scroll = (y, h)),
            false => Message::Noop,
        }
    });
    let head = container(head).padding(iced::Padding::new(8.0).bottom(if mini { 3 } else { 4 }));
    let body = column![head, chips, column![tools, list].spacing(8)];
    let body = container(body.spacing(12).padding(8)).width(w);
    let on = act(|a| {
        let h = a.hover.take().filter(|h| h.starts_with("lib"));
        a.hover = h.or(Some("lib".into()));
    });
    let off = act(|a| a.hover = a.hover.take().filter(|h| !h.starts_with("lib")));
    let m = mouse_area(body.height(Fill)).on_enter(on);
    m.on_exit(off).into()
}

#[cfg(test)]
#[test]
pub(super) fn sidebar_caches_sorted_filtered_rows() {
    let mut a = App::default();
    let lib = Lib {
        albums: ["z", "a"]
            .map(|name| crate::api::Album {
                id: name.into(),
                name: name.into(),
                ..Default::default()
            })
            .into(),
        ..Default::default()
    };
    a.cache.insert(
        "lib".into(),
        (std::time::Instant::now(), std::sync::Arc::new(lib)),
    );
    let first = |a: &App, q: &str| lib_rows(a, q, 0).0[0].1.to_string();
    assert_eq!(first(&a, ""), "z");
    a.cfg.settings.lib_sort = 1;
    assert_eq!(first(&a, ""), "a");
    a.cfg.settings.pins.push("album:z".into());
    assert_eq!(first(&a, ""), "z");
    assert_eq!(first(&a, "a"), "a");
    a.lib_filter = 3;
    assert!(lib_rows(&a, "", 0).0.is_empty());
    a.lib_filter = 0;
    a.cache.insert(
        "lib".into(),
        (
            std::time::Instant::now(),
            std::sync::Arc::new(Lib::default()),
        ),
    );
    assert!(lib_rows(&a, "", 0).0.is_empty());
}
