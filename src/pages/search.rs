use super::*;
use iced::widget::column;

pub(super) type Hit = (usize, usize);
pub(crate) fn matching_playlists<'a>(app: &'a App, q: &str) -> impl Iterator<Item = &'a Playlist> {
    let q = q.to_lowercase();
    app.data::<Lib>("lib")
        .into_iter()
        .flat_map(|l| &l.playlists)
        .filter(move |p| contains(&p.name, &q))
}

pub fn browse(app: &App) -> (f32, usize, f32, f32) {
    let w = (app.main_w() - 24.0).min(1176.0);
    let cols = (w / 280.0).max(2.0) as usize;
    let tw = w / cols as f32 - 24.0;
    (w, cols, tw, (tw * 0.5625).round())
}

pub fn genre_cover<'a>(app: &'a App, name: &str) -> Option<&'a str> {
    let home = app.data::<Home>("home").into_iter().flatten();
    let lib = app.data::<Lib>("lib").into_iter().map(|l| &l.albums);
    let all = app.catalog.as_ref().map(|c| &c.data.1);
    let hit = |a: &&Album| a.genre_names().any(|g| g.eq_ignore_ascii_case(name));
    home.chain(lib)
        .chain(all)
        .flatten()
        .find(hit)
        .map(|a| &*a.cover)
}

pub(super) fn search<'a>(app: &'a App, q: &str) -> Option<El<'a>> {
    if q.is_empty() {
        let gs = app.data::<Vec<Genre>>("genres")?;
        let (w, cols, tw, th) = browse(app);
        let tile = |n: usize| -> El<'a> {
            let g = &gs[n];
            let label = bold(&g.name, 24.0).wrapping(text::Wrapping::WordOrGlyph);
            let b = button(label).padding(Padding::new(16.0).right(76));
            let b = b.width(tw).height(th);
            let b = b.style(theme::btn([theme::hue(n); 3], [TEXT; 3], 8.0));
            let b = b.on_press(go("genre", &g.name));
            let px = tw * 0.45;
            let art = genre_cover(app, &g.name).and_then(|c| app.image(c, app.bucket(px.round())));
            let edge = art.is_some().then(|| {
                let border = iced::border::rounded(12).color(theme::PANEL).width(4);
                let f = container(Space::new()).width(tw + 8.0).height(th + 8.0);
                container(f.style(move |_| container::Style::default().border(border))).padding(8)
            });
            let b = match art {
                Some(h) => turned(b, h, px),
                None => b.into(),
            };
            let tile = container(b).padding(12);
            stack![tile].push(edge).into()
        };
        let title = container(bold("Browse all", 24.0));
        let title = title.padding(Padding::new(PAD).top(67).bottom(8));
        let col = column![title, grid(app, gs.len(), cols, th + 24.0, 104.0, tile)];
        return Some(container(col.width(w + 24.0)).center_x(Fill).into());
    }
    let (artists_res, albums_res, songs_res) = app.data::<Trio>(&app.route)?;
    let pls: Vec<_> = matching_playlists(app, q).collect();
    let only_pls = artists_res.is_empty() && albums_res.is_empty() && songs_res.is_empty();
    if only_pls && pls.is_empty() {
        let title = bold(format!("No results found for \u{201c}{q}\u{201d}"), 24.0);
        let hint = "Make sure that the spelling is correct. Use fewer words or different words.";
        let hint = sub(hint, 16.0);
        let col = column![title, hint].spacing(16).align_x(Center);
        return Some(container(col).center_x(Fill).padding(80).into());
    }
    let tab = app.search_tab;
    let chips = ["All", "Songs", "Albums", "Artists", "Playlists"].into_iter();
    let chips = chips.enumerate();
    let chips = chips.map(|(n, l)| {
        let m = task(move |a| {
            a.search_tab = n;
            (a.sel, a.picked) = (None, Default::default());
            a.scrolls.remove(&a.route);
            a.scroll_to(0.0)
        });
        theme::chip_btn(l, tab == n, m)
    });
    let x0 = ((app.main_w() - 1152.0) / 2.0).max(PAD);
    let chips = Row::with_children(chips).spacing(8);
    let chips = container(chips).padding(Padding::new(16.0).left(x0).right(PAD));
    let (k, cw) = app.grid();
    let tiles = |n, f: &dyn Fn(usize) -> El<'a>| {
        let g = grid(app, n, k, cw + 52.0, grid_y(app), f);
        container(g).padding(Padding::from([0, 12]).top(27)).into()
    };
    let by = |a: &Album| match a.year {
        0 => a.artist.to_string(),
        y => format!("{y}{DOT}{}", a.artist),
    };
    let body: El = match tab {
        1 => {
            let c = cols(app, true, false, songs_res.len());
            let rows = songs_res.iter().enumerate();
            let rows = rows.map(|(n, s)| track(app, s, n, &app.route, c, false));
            let rows = container(Column::with_children(rows)).padding([0.0, PAD]);
            column![table_head(app, c, 16.0), rows].into()
        }
        2 => tiles(albums_res.len(), &|n| {
            album_card(app, &albums_res[n], by(&albums_res[n]))
        }),
        3 => tiles(artists_res.len(), &|n| artist_card(app, &artists_res[n])),
        _ if tab == 4 || only_pls => tiles(pls.len(), &|n| playlist_card(app, pls[n])),
        _ => {
            let (top, mix) = search_hits((artists_res, albums_res, songs_res), q);
            let rw = (app.main_w() - 2.0 * PAD).min(1152.0);
            let pick = |h: Hit| hit(app, &app.route, (artists_res, albums_res, songs_res), h);
            let save = |k: usize, id: &str, on: bool| -> El<'a> {
                let on = app.star_state(k, id).unwrap_or(on);
                let follow = bold(["Follow", "Following"][usize::from(on)], 14.0);
                match k {
                    0 => pill(follow, Message::Star(0, vec![id.into()], !on)),
                    _ => heart_btn(k, id, on, 16.0),
                }
            };
            let top = top.map(|h| {
                let (cid, name, line, id, on, live, nav, play, menu) = pick(h);
                let tw = rw - 32.0 - 72.0 - 24.0 - 3.0 * 16.0 - 100.0 - 48.0;
                let text = column![ell(name, tw, 24.0, Bold), sub(line, 14.0)].spacing(2);
                let green = i(play_icon(app, live), 19.0).color(BG).center();
                let green = theme::sq(green, 48.0).style(theme::accent).on_press(play);
                let green = grow(green, 1.0);
                let r = row![cover(app, cid, 72.0, h.0 == 0), text.width(Fill)].spacing(24);
                let r = r.push(row![save(h.0, id, on), green].spacing(16).align_y(Center));
                let bg = [theme::tint(0.1), theme::tint(0.2), theme::tint(0.1)];
                let style = theme::btn(bg, [TEXT; 3], 6.0);
                let b = button(r.align_y(Center)).padding(16).style(style);
                mouse_area(b.on_press(nav)).on_right_press(menu)
            });
            let tw = (rw - 128.0) * 30.0 / 37.0 - 76.0;
            let rows = mix.into_iter().enumerate().map(|(n, h)| -> El<'a> {
                let (cid, name, by, id, on, live, nav, play, menu) = pick(h);
                let hk = format!("{}#m{n}", app.route);
                let hot = app.hover.as_deref() == Some(hk.as_str());
                let round = h.0 == 0;
                let thumb = cover(app, cid, 64.0, round);
                let over = i(play_icon(app, live), 24.0).center();
                let over = btn(over, play.clone()).width(64).height(64);
                let rad = if round { 32.0 } else { 4.0 };
                let over = container(over).style(fill(Color { a: 0.5, ..BG }, rad));
                let text = column![
                    ell(name, tw, 16.0, Medium),
                    ell(by, tw, 14.0, Normal).color(SUB)
                ];
                let thumb: El = match hot {
                    true => stack![thumb, over].into(),
                    false => thumb,
                };
                let lead = row![thumb, text.spacing(2)].spacing(12);
                let tag = container(bold(HITS[h.0], 12.0).color(SUB)).padding([5, 8]);
                let tag = tag.style(fill(theme::tint(0.1), 4.0));
                let dots = hot.then(|| {
                    let m = Message::MenuBelow(Box::new(menu.clone()), 9.0, 8.0);
                    focusable(icon_btn(i::DOTS, 16.0, m.clone()), Some(m), 16.0, None)
                });
                let tail = row![dots, save(h.0, id, on)].spacing(8).align_y(Center);
                let r = row![
                    lead.align_y(Center).width(FillPortion(30)),
                    container(tag).width(FillPortion(7)),
                    container(tail).align_right(80)
                ];
                let r = r.spacing(16).align_y(Center).height(80);
                let r = container(r.padding(Padding::new(8.0).left(12).right(4)));
                let sel = app.sel.as_ref().is_some_and(|x| x.0 == app.route);
                let open = match h.0 {
                    2 => app.menu.is_some() && sel && app.picked.contains(&h.1),
                    k => app.menu_on(&format!("{}:{id}", ["artist", "album"][k])),
                };
                let r = r.style(theme::wash([0.0, 0.1][usize::from(hot || open)]));
                let m = mouse_area(r).on_right_press(menu).on_double_click(play);
                let m = if h.0 == 2 { m } else { m.on_press(nav) };
                hov(m, hk, None).into()
            });
            let col = column![top, Column::with_children(rows)].spacing(16);
            let col = col.width(rw);
            container(col)
                .padding(Padding::new(PAD).top(0).left(x0))
                .into()
        }
    };
    let none = container(sub("There are no results to show.", 16.0)).padding([0.0, PAD]);
    let empty = [
        false,
        songs_res.is_empty(),
        albums_res.is_empty(),
        artists_res.is_empty(),
        pls.is_empty(),
    ][tab];
    let body = if empty { none.into() } else { body };
    Some(column![chips, body].width(Fill).into())
}

pub(super) const HITS: [&str; 4] = ["Artist", "Album", "Song", "Playlist"];
pub(super) type Found<'a> = (
    &'a str,
    &'a str,
    String,
    &'a str,
    bool,
    bool,
    Message,
    Message,
    Message,
);

pub(super) fn hit<'a>(
    app: &'a App,
    key: &str,
    t: (&'a [Artist], &'a [Album], &'a [Song]),
    (k, i): Hit,
) -> Found<'a> {
    let (cid, name, id, on, nav, by): (&str, &str, &str, bool, _, &str) = match k {
        0 => {
            let a = &t.0[i];
            (&a.cover, &a.name, &a.id, a.starred, go("artist", &a.id), "")
        }
        1 => {
            let a = &t.1[i];
            let nav = go("album", &a.id);
            (&a.cover, &a.name, &a.id, a.starred, nav, &a.artist)
        }
        2 => {
            let s = &t.2[i];
            let nav = go("album", &s.album_id);
            (&s.cover, &s.title, &s.id, s.starred, nav, &s.artist)
        }
        _ => {
            let p = &app
                .data::<Lib>("lib")
                .expect("a playlist is found")
                .playlists[i];
            let nav = go("playlist", &p.id);
            (&p.cover, &p.name, &p.id, false, nav, &p.owner)
        }
    };
    let line = match by {
        "" => HITS[k].to_owned(),
        by => format!("{}{DOT}{by}", HITS[k]),
    };
    let ctx = || format!("{}:{id}", ["artist", "album", "", "playlist"][k]);
    let live = match k {
        2 => app.current_song().is_some_and(|x| &*x.id == id),
        _ => app.ctx == ctx() && app.current_song().is_some(),
    };
    let play = match (live, k) {
        (true, _) => Message::Toggle,
        (_, 2) => Message::PlayAt(key.into(), i),
        _ => Message::PlayCtx(ctx(), 0),
    };
    let menu = match k {
        0 => Message::Menu(Box::new(MenuKind::Artist(t.0[i].clone()))),
        1 => Message::Menu(Box::new(MenuKind::Album(Box::new(t.1[i].clone())))),
        _ => Message::RowMenu(key.into(), i),
    };
    (cid, name, line, id, on, live, nav, play, menu)
}

pub fn quick(app: &App) -> Vec<(Hit, Found<'_>)> {
    let q = app.quick.as_deref().unwrap_or("").trim();
    let key = format!("search:{q}");
    let t: (&[Artist], &[Album], &[Song]) = match app.data::<Trio>(&key).filter(|_| !q.is_empty()) {
        Some(t) => (&t.0, &t.1, &t.2),
        None if q.is_empty() => (&[], app.data::<Home>("home").map_or(&[], |h| &h[0]), &[]),
        None => return Vec::new(),
    };
    let (top, mix) = match q.is_empty() {
        true => (None, (0..t.1.len()).map(|i| (1, i)).collect()),
        false => search_hits(t, q),
    };
    let lists = app.data::<Lib>("lib").map_or(&[][..], |l| &l.playlists);
    let names = lists.iter().enumerate();
    let lists = names.filter(|(_, p)| !q.is_empty() && contains(&p.name, &q.to_lowercase()));
    let lists = lists.take(3).map(|(i, _)| (3, i));
    let all = top.into_iter().chain(lists).chain(mix);
    let mut all: Vec<_> = all.map(|h| (h, hit(app, &key, t, h))).collect();
    all.sort_by_cached_key(|(h, f)| class(h.0, f.1, q));
    all
}

pub(super) fn class(k: usize, name: &str, q: &str) -> u8 {
    let (name, q) = (crate::api::fold(name), crate::api::fold(q));
    let name = name
        .strip_prefix("the ")
        .filter(|_| k == 0)
        .unwrap_or(&name);
    crate::api::rank(name, q.strip_prefix("the ").unwrap_or(&q)).map_or(4, |c| c.min(4))
}

pub fn search_hits(t: (&[Artist], &[Album], &[Song]), q: &str) -> (Option<Hit>, Vec<Hit>) {
    let lengths = [t.0.len(), t.1.len(), t.2.len()];
    let name = |&(k, i): &Hit| match k {
        0 => &*t.0[i].name,
        1 => &*t.1[i].name,
        _ => &t.2[i].title,
    };
    let order = [(2, 0..6), (0, 0..2), (1, 0..4), (2, 6..10)];
    let mix = order.into_iter().flat_map(|(k, range)| {
        range
            .take_while(move |&i| i < lengths[k])
            .map(move |i| (k, i))
    });
    let mut mix: Vec<_> = mix.map(|h| (class(h.0, name(&h), q), h)).collect();
    mix.sort_by_key(|m| m.0);
    let top = mix
        .iter()
        .min_by_key(|&&(c, (k, _))| (c, if c < 4 { k } else { 2 - k }));
    let top = top.map(|m| m.1);
    (
        top,
        mix.into_iter()
            .map(|m| m.1)
            .filter(|h| Some(*h) != top)
            .collect(),
    )
}
