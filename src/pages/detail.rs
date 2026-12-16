use super::*;
use iced::widget::column;

pub fn art_px(app: &App) -> f32 {
    (128.0 + (app.main_w() - 600.0) * 104.0 / 424.0).clamp(128.0, 232.0)
}

pub fn banner_h(app: &App) -> f32 {
    (app.view_size().1 * 0.4).clamp(340.0, 500.0).round()
}

pub fn banner(app: &App) -> Option<String> {
    let artist = app.data::<(Artist, Vec<Album>)>(&app.route);
    let (a, _) = artist.filter(|_| app.cfg.settings.banners)?;
    let Some(url) = app.data::<String>(&a.banner_key()) else {
        return Some(String::new());
    };
    let tenths = (app.pane_w() / banner_h(app) * 10.0).round();
    (!url.is_empty()).then(|| format!("b{tenths}:{url}"))
}

pub fn hero_h(app: &App) -> f32 {
    art_px(app) + PAD + 72.0
}

pub(super) fn own_pl(app: &App) -> Option<&(Playlist, Vec<Song>)> {
    let pl = app.data::<(Playlist, Vec<Song>)>(&app.route);
    pl.filter(|(p, _)| app.owns(p))
}

pub fn add_songs(app: &App) -> impl Iterator<Item = &Song> {
    let q = app.pl_more.as_deref().unwrap_or("").trim();
    let songs = if q.is_empty() {
        &app.recent[..]
    } else {
        app.data::<Trio>(&format!("search:{q}"))
            .map_or(&[][..], |t| &t.2)
    };
    songs.iter().filter(|s| s.url.is_empty()).take(20)
}

pub(crate) fn finder_songs(app: &App) -> impl Iterator<Item = &Song> {
    let typed = app.pl_more.as_deref().is_some_and(|q| !q.trim().is_empty());
    add_songs(app).take(if typed { 10 } else { 0 })
}

pub(super) fn find_input<'a>(q: &str, id: &'static str) -> iced::widget::TextInput<'a, Message> {
    let field = text_input("Search for songs", q).id(id);
    let field = field.on_input(|v| task(move |a| a.type_search(v.clone(), 1, false)));
    let field = field.icon(theme::glass(16.0, 8.0));
    let submit = task(|a| a.type_search(a.pl_more.clone().unwrap_or_default(), 1, true));
    field.on_submit(submit)
}

pub(super) fn find_box<'a>(
    app: &App,
    hint: &'a str,
    id: &'static str,
    w: f32,
    shut: impl FnOnce(Message) -> El<'a>,
) -> El<'a> {
    let Some(q) = &app.pl_find else {
        return shut(task(move |a| {
            a.recording = None;
            a.pl_find = Some(String::new());
            iced::widget::operation::focus(id)
        }));
    };
    let style = theme::input([ELEVATED; 2], [BG; 2], [0.0; 2], 4.0);
    let t = text_input(hint, q).id(id).width(w).size(14).style(style);
    let t = t.on_input(|v| {
        act(move |a| {
            a.recording = None;
            a.pl_find = Some(v.clone());
        })
    });
    let t = t.on_submit(Message::Noop).icon(theme::glass(16.0, 8.0));
    let t = t.padding(Padding::new(8.0).left(12).right(28));
    let close = act(|a| (a.recording, a.pl_find) = (None, None));
    let x = icon_btn(i::X, 14.0, close);
    stack![t, container(x).align_right(Fill).center_y(Fill)]
        .width(w)
        .into()
}

pub(super) struct Page<'a> {
    pub(super) art: El<'a>,
    pub(super) kind: &'static str,
    pub(super) title: &'a str,
    pub(super) meta: El<'a>,
    pub(super) color: Color,
    pub(super) extra: Vec<El<'a>>,
}

pub(super) fn page<'a>(app: &App, p: Page<'a>, body: El<'a>) -> El<'a> {
    let px = art_px(app);
    let title = |tw: f32| huge(p.title, tw);
    let low = theme::limit(p.color, theme::DEEP);
    let bg = [(0.0, theme::limit(p.color, theme::HEAD)), (1.0, low)];
    let hero: El = if let Some(key) = &banner(app) {
        let bh = banner_h(app);
        let img = app.image(key, 640);
        let img = img.map(|h| image(h).width(Fill).height(bh));
        let img = img.map(|i| i.content_fit(iced::ContentFit::Fill));
        let a = |x| BG.scale_alpha(x);
        let dim = bands(&[(0.0, CLEAR), (0.5, a(0.1)), (1.0, a(0.6))]);
        let dim = container(dim).height(bh);
        let text = column![title(app.main_w() - 2.0 * PAD), p.meta].spacing(8);
        let text = container(text).padding(PAD);
        let text = mid(text.width(Fill).height(bh).align_bottom(bh));
        let back = container(bands(&bg)).width(Fill).height(bh);
        stack![back].push(img).push(dim).push(text).into()
    } else {
        let id = app.route.strip_prefix("playlist:");
        let edit = id.filter(|id| app.playlist(id).is_some_and(|p| app.owns(p)));
        let edit = edit.map(|id| Message::Modal(id.into(), 1));
        let click = |e: El<'a>| -> El<'a> {
            let hand = iced::mouse::Interaction::Pointer;
            match edit.clone() {
                Some(m) => mouse_area(e).on_press(m).interaction(hand).into(),
                None => e,
            }
        };
        let kind = (!p.kind.is_empty()).then(|| txt(p.kind, 14.0).font(theme::fw(Medium)));
        let name = click(title(app.main_w() - 3.0 * PAD - px).into());
        let line = |e: El<'a>, gap: f32| container(e).padding(padding::left(2).bottom(gap));
        let kind = kind.map(|k| line(k.into(), 6.0));
        let info = column![kind, name, Space::new().height(13), line(p.meta, 0.0)];
        let art = container(click(p.art)).padding(padding::bottom(2));
        let hero = row![art, info].spacing(PAD - 2.0).align_y(iced::Bottom);
        let hero = container(hero).padding(Padding::new(PAD).top(72.0).bottom(22));
        let hero = hero.width(Fill);
        back(&bg, 0.0, mid(hero.height(hero_h(app))))
    };
    let compact = app.cfg.settings.compact;
    let pl = app.data::<(Playlist, Vec<Song>)>(&app.route);
    let pl = pl.is_some_and(|(p, s)| s.is_empty() && p.song_count == 0);
    let none = app.data::<(Vec<Song>, usize)>(&app.route);
    let none = none.is_some_and(|x| x.1 == 0)
        || app.data::<Vec<u32>>(&app.route).is_some_and(Vec::is_empty)
        || app.route == "liked" && app.data::<Lib>("lib").is_some_and(|l| l.songs.is_empty());
    let empty = app.route == "profile" || pl || none;
    let tables = ["album", "playlist", "liked", "songs"];
    let view = (!empty && tables.contains(&app.route.split(':').next().unwrap_or(""))).then(|| {
        let label = match app.route.starts_with("playlist:") {
            true => ORDER[usize::from(app.pl_sort & 15)],
            false => ["List", "Compact"][usize::from(compact)],
        };
        let glyph = [i::LIST, i::COMPACT][usize::from(compact)];
        container(picker(app, MenuKind::View, label, glyph)).padding(padding::right(8))
    });
    let bar = Row::new().push((!empty).then(|| play_btn(app, 56.0, &app.route, 1.0)));
    let shuffle = Message::PlayCtx(app.route.clone(), 1);
    let bar = bar.push((!empty).then(|| tool_btn(i(i::SHUFFLE_BIG, 32.0), shuffle)));
    let bar = bar.extend(p.extra).push(view).spacing(PAD);
    let bar = container(bar.align_y(Center)).center_y(BAR);
    let bar = bar.padding([0.0, PAD]);
    let top = Color::from_rgb(
        low.r * 0.7 + 0.3 * theme::PANEL.r,
        low.g * 0.7 + 0.3 * theme::PANEL.g,
        low.b * 0.7 + 0.3 * theme::PANEL.b,
    );
    let rest = fade(top, 173.0, column![bar, body]);
    column![hero, rest].into()
}

pub(super) fn meta<'a>(lead: impl Into<El<'a>>, rest: String) -> El<'a> {
    row![lead.into(), sub(rest, 14.0)].align_y(Center).into()
}

pub(super) fn detail_of(app: &App) -> Option<(Page<'_>, Rows<'_, Song>, Cols)> {
    let key = app.route.as_str();
    let px = art_px(app);
    if let Some((a, songs)) = app.data::<(Album, Vec<Song>)>(key) {
        let names = a.artists.iter().map(|x| (&*x.id, &*x.name));
        let mut names: Vec<_> = names.collect();
        if names.is_empty() {
            names.push((&a.artist_id, &a.artist));
        }
        let face = a.artists.first().map(|x| &*x.cover);
        let face = face.filter(|c| !c.is_empty()).unwrap_or(&a.artist_id);
        let links = names.iter().enumerate().map(|(n, (id, name))| {
            let x = [0.0, theme::width(DOT, 14.0, Bold)][usize::from(n > 0)];
            let w = theme::width(name, 14.0, Bold);
            let name = format!("{}{name}", if n > 0 { DOT } else { "" });
            let b = link_btn(bold(name, 14.0), TEXT, go("artist", id));
            theme::underline(b, x, w, 14.0)
        });
        let face = (names.len() == 1).then(|| cover(app, face, 24.0, true));
        let links = Row::with_children(links).height(24).align_y(Center);
        let lead = row![face, links].spacing(8);
        let year = (a.year > 0).then(|| format!("{DOT}{}", a.year));
        let (year, len) = (year.unwrap_or_default(), fmt_long(a.duration));
        let rest = format!("{year}{DOT}{}, {len}", plural(a.song_count, "song"));
        let liked = app.star_state(1, &a.id).unwrap_or(a.starred);
        let heart = heart_btn(1, &a.id, liked, 32.0);
        let p = Page {
            art: glow(cover(app, &a.cover, px, false)),
            kind: kind(a).0,
            title: &a.name,
            meta: meta(lead.align_y(Center), rest),
            color: head_color(app, &a.cover),
            extra: vec![
                heart,
                dots(MenuKind::Album(Box::new(a.clone()))),
                Space::new().width(Fill).into(),
            ],
        };
        let c = cols(app, true, false, songs.len().max(a.song_count as usize));
        let w = c.0 + c.1;
        let fr = (app.main_w() - 2.0 * PAD - 80.0 - c.3) / 7.0;
        let c = [c, (4.0 * fr, w - 4.0 * fr, c.2, c.3)][usize::from(c.1 > 0.0)];
        return Some((p, Rows(songs, None), c));
    }
    if let Some((p, songs)) = app.data::<(Playlist, Vec<Song>)>(key) {
        let len = fmt_long(p.duration);
        let rest = match p.song_count {
            0 => String::new(),
            n => format!("{DOT}{}, {len}", plural(n, "song")),
        };
        let shut = |m| tool_btn(i(i::SEARCH, 20.0), m).into();
        let find = find_box(app, "Search in playlist", "plfind", 220.0, shut);
        let some = !songs.is_empty() || p.song_count > 0;
        let comment = (!p.comment.is_empty()).then(|| sub(&p.comment, 14.0));
        let owner = row![avatar(&p.owner, 24.0), bold(&p.owner, 14.0)].spacing(8);
        let meta = column![comment, meta(owner.align_y(Center), rest)];
        let page = Page {
            art: glow(cover(app, &p.cover, px, false)),
            kind: ["Private Playlist", "Public Playlist"][usize::from(p.public)],
            title: &p.name,
            meta: meta.spacing(8).into(),
            color: head_color(app, &p.cover),
            extra: vec![
                dots(MenuKind::Playlist(p.clone())),
                Space::new().width(Fill).into(),
                some.then_some(find).into(),
            ],
        };
        let songs = app.songs_of(key).map_or(Rows(songs, None), |x| x.0);
        let n = songs.len().max(p.song_count as usize);
        return Some((page, songs, cols(app, true, true, n)));
    }
    let liked = key == "liked";
    let (items, _) = app
        .songs_of(key)
        .filter(|_| liked || key.split(':').next() == Some("songs"))?;
    let total = app.data::<(Vec<Song>, usize)>(key).map_or(0, |x| x.1);
    let server = app.session.as_ref().map(|s| &s.server);
    let (user, native) = server.map_or(("", false), |s| (s.user.as_str(), s.native));
    let n = total.max(items.len());
    let len = (liked && n > 0).then(|| {
        let l = app.data::<Lib>("lib").expect("loaded liked songs");
        let seconds = l
            .duration
            .get_or_init(|| l.songs.iter().map(|s| s.duration).sum());
        format!(", {}", fmt_long(*seconds))
    });
    let count = (liked || native).then(|| {
        let songs = plural(n as u32, "song");
        format!("{DOT}{songs}{}", len.unwrap_or_default())
    });
    const SORTS: [(&str, &str); 8] = [
        ("name", "Title"),
        ("artist", "Artist"),
        ("album", "Album"),
        ("newest", "Recently added"),
        ("recent", "Recently played"),
        ("frequent", "Most played"),
        ("year", "Year"),
        ("rating", "Rating"),
    ];
    let sort = (!liked && native).then(|| {
        let cur = key.strip_prefix("songs:").unwrap_or("name");
        let on = SORTS.iter().find(|(k, _)| *k == cur).map(|(_, l)| *l);
        let to = |l: &str| SORTS.iter().find(|(_, x)| *x == l).expect("a sort label").0;
        let sort = pick_list(SORTS.map(|(_, l)| l), on, move |l| go("songs", to(l)));
        let sort = sort.text_size(14).padding([8, 12]);
        sort.style(theme::pick(true)).menu_style(theme::pick_menu)
    });
    let heads = [
        ("Library", "Songs", color!(0x1e6b52)),
        ("Playlist", "Liked Songs", LIKED),
    ];
    let (kind, title, color) = heads[usize::from(liked)];
    let art = match liked {
        true => glow(liked_art(px)),
        false => glow(art(px, i(i::MUSIC, 0.0).color(ACCENT), SONGS_BG)),
    };
    let owner = row![avatar(user, 24.0), bold(user, 14.0)].spacing(8);
    let meta = meta(owner.align_y(Center), count.unwrap_or_default());
    let mut extra = vec![Space::new().width(Fill).into()];
    extra.extend(sort.map(Into::into));
    let page = Page {
        art,
        kind,
        title,
        meta,
        color,
        extra,
    };
    Some((page, items, cols(app, true, true, n)))
}

pub(super) fn finder<'a>(app: &'a App, p: &'a Playlist, empty: bool) -> El<'a> {
    if !empty && (app.panel == 4 || app.pl_more.is_none()) {
        let m = (app.panel != 4).then_some(Message::Panel(4));
        let open = button(bold("Find more", 14.0)).padding(0);
        let open = open.style(theme::link(TEXT));
        return container(open.on_press_maybe(m))
            .padding([16.0, PAD])
            .into();
    }
    let q = app.pl_more.as_deref().unwrap_or("");
    let x = (!empty).then(|| tool_btn(i(i::X, 24.0), act(|a| a.pl_more = None)));
    let head = bold("Find songs for your playlist", 24.0).width(Fill);
    let head = row![head, x].align_y(Center);
    let style = theme::input([ELEVATED; 2], [ELEVATED; 2], [0.0; 2], 4.0);
    let field = find_input(q, "plmore").width(360).size(14).style(style);
    let w = (app.main_w() - 2.0 * PAD - 200.0) / 2.0;
    let rows = finder_songs(app).map(|s| {
        let art = cover(app, &s.cover, 40.0, false);
        let add = Message::PlAdd(p.id.clone(), vec![s.id.clone()]);
        let add = pill(bold("Add", 14.0), add);
        let album = container(theme::ell(&*s.album, w - 16.0, 14.0, Normal).color(SUB)).width(w);
        let r = row![
            media(art, &s.title, &*s.artist, w - 52.0, TEXT),
            album,
            Space::new().width(Fill),
            add
        ];
        let r = container(r.spacing(12).align_y(Center)).padding([4, 8]);
        hot_row(app, format!("add:{}", s.id), r)
    });
    let col = column![head, field.padding([10, 12])].spacing(16);
    let col = col.push(Column::with_children(rows));
    container(col.spacing(16)).padding([16.0, PAD]).into()
}

pub fn more_by<'a>(app: &'a App, a: &Album) -> Vec<&'a Album> {
    let key = format!("artist:{}", a.artist_id);
    let all = app.data::<(Artist, Vec<Album>)>(&key);
    let all = all.map_or(&[][..], |x| &x.1[..]);
    all.iter()
        .filter(|x| x.id != a.id)
        .take(app.grid().0)
        .collect()
}

pub(super) fn detail<'a>(app: &'a App, p: Page<'a>, songs: Rows<'a, Song>, c: Cols) -> El<'a> {
    let loaded = app.route == "liked" || app.cache.contains_key(&app.route);
    let y0 = list_y(app);
    let (pl, edits) = (own_pl(app), app.mine_pl(&app.route));
    let empty = edits && pl.is_some_and(|(p, s)| s.is_empty() && p.song_count == 0);
    let liked = app.route == "liked";
    let tools = pl.filter(|_| !empty).map(|(p, _)| {
        let pill = |c, label, on: bool, m| {
            let r = row![i(c, 16.0), bold(label, 14.0)].spacing(8);
            let k = usize::from(on);
            let bg = [[0.1, 0.2, 0.2].map(theme::tint), [TEXT; 3]][k];
            let b = button(r.align_y(Center)).padding(Padding::new(6.0).left(12).right(16));
            b.style(theme::solid(bg, [TEXT, BG][k])).on_press(m)
        };
        let add = edits.then(|| pill(i::PLUS, "Add", app.panel == 4, Message::Panel(4)));
        let edit = Message::Modal(p.id.clone(), 1);
        let edit = pill(i::PENCIL, "Name & details", false, edit);
        container(row![add, edit].spacing(8)).padding(Padding::new(PAD).top(6).bottom(6))
    });
    let head = (!empty && !(liked && songs.is_empty())).then(|| table_head(app, c, 16.0));
    let body = column![tools, head];
    let body = body.push(vlist(app, &songs, &app.route, c, y0));
    let none = (loaded && songs.is_empty() && !empty).then(|| -> El<'a> {
        if !liked {
            return container(sub("There are no songs to show.", 16.0))
                .padding(PAD)
                .into();
        }
        let title = bold("Songs that you like show here", 32.0);
        let hint = txt("To save a song, click the plus icon.", 16.0);
        container(blank(None, title, hint, "Find songs"))
            .center_x(Fill)
            .padding(64)
            .into()
    });
    let body = body.push(none);
    let find = pl.filter(|_| edits && (loaded || empty));
    let body = body.push(find.map(|(p, _)| finder(app, p, empty)));
    let foot = app
        .data::<(Album, Vec<Song>)>(&app.route)
        .filter(|_| loaded)
        .map(|(a, _)| {
            let day = Some(date(&a.release_date, true)).filter(|d| !d.is_empty());
            let day = day.or((a.year > 0).then(|| a.year.to_string()));
            let year = Some(a.year).filter(|&y| y > 0).map(|y| format!("{y} "));
            let year = year.unwrap_or_default();
            let label =
                (!a.labels.is_empty()).then(|| format!("\u{2117} {year}{}", a.labels.join(", ")));
            let notes = column![day.map(|d| sub(d, 14.0)), label.map(|l| sub(l, 12.0))].spacing(2);
            let year = |x: &Album| match x.year {
                0 => String::new(),
                y => y.to_string(),
            };
            let more = more_by(app, a).into_iter();
            let more = more.map(|x| album_card(app, x, year(x)));
            let all = Some(format!("discography:{}", a.artist_id));
            let more = shelf(format!("More by {}", a.artist), all, more);
            let notes = container(notes).padding(Padding::from([0.0, PAD]).top(9));
            column![notes, more]
                .spacing(66)
                .padding(padding::bottom(PAD))
        });
    page(app, p, body.push(foot).into())
}

pub(super) fn blank<'a>(
    icon: Option<El<'a>>,
    title: text::Text<'a>,
    hint: text::Text<'a>,
    find: &'a str,
) -> El<'a> {
    let find = button(bold(find, 16.0)).padding([12, 32]);
    let find = find.style(theme::solid([TEXT, color!(0xf0f0f0), color!(0xb7b7b7)], BG));
    let find = find.on_press(Message::Nav("search".into()));
    let top = [16, 32][usize::from(icon.is_some())];
    let head = column![icon, title].spacing(40);
    let col = column![
        head.align_x(Center),
        hint.align_x(Center),
        container(find).padding(padding::top(top))
    ];
    col.spacing(8).align_x(Center).into()
}

pub(super) fn sticky<'a>(
    app: &'a App,
    header: Option<(&'a str, Color, Option<Cols>)>,
) -> Option<El<'a>> {
    let off = app.scrolls.get(&app.route).map_or(0.0, |s| s.0);
    let bar = |c: El<'a>, bg: Color| {
        let c = mid(container(c).padding([0, 16]).center_y(64).width(Fill));
        container(c).style(fill(bg, 0.0))
    };
    if lyric_line(app) == usize::MAX - 1 {
        let t = bold("Show the current line", 14.0);
        let b = button(t).padding([10, 20]);
        let b = b.on_press(act(|a| a.lyric = true));
        let b = b.style(theme::btn([TEXT; 3], [BG; 3], 500.0));
        let b = container(b).center_x(Fill).align_bottom(Fill);
        return Some(b.padding(24).into());
    }
    if let Some((id, f, a, albums)) = disc_args(app) {
        if off <= grid_y(app) - 120.0 {
            return None;
        }
        let tools = container(disc_tools(app, a, id, f)).padding([0.0, PAD]);
        let tools = mid(tools.center_y(56).width(Fill));
        let tools = container(tools).style(fill(theme::PANEL, 0.0));
        if app.cfg.settings.disc_grid {
            return Some(column![Option::<El>::None, tools].into());
        }
        let al = disc_rows(app, albums, f)
            .find(|r| r.0 + r.1 > off + 120.0)?
            .2;
        let key = format!("album:{}", al.id);
        let title = ell(&*al.name, app.main_w() - 120.0, 24.0, Bold);
        let head = row![play_btn(app, 48.0, &key, 1.0), title].spacing(8);
        let head = head.align_y(Center);
        let head = bar(
            head.into(),
            theme::limit(head_color(app, &al.cover), theme::DEEP),
        );
        return Some(column![head, tools].into());
    }
    if off <= hero_h(app) - 24.0 {
        return None;
    }
    if app.route == "profile" {
        let user = app.session.as_ref().map_or("", |s| s.server.user.as_str());
        let t = ell(user, app.main_w() - 2.0 * PAD, 24.0, Bold);
        let bg = theme::limit(initial(user).1, theme::DEEP);
        return Some(bar(t.into(), bg).into());
    }
    let artist = app.data::<(Artist, Vec<Album>)>(&app.route);
    let (title, color, cols, banner, some) = match artist {
        Some((a, _)) => {
            let b = banner(app);
            let color = head_color(app, b.as_deref().unwrap_or(&a.cover));
            (&a.name[..], color, None, b.is_some(), true)
        }
        None => {
            let (title, color, cols) = header?;
            (title, color, cols, false, cols.is_some())
        }
    };
    let top = [hero_h(app), banner_h(app)][usize::from(banner)];
    if off <= top - 24.0 {
        return None;
    }
    let title = ell(title, app.main_w() - 120.0, 24.0, Bold);
    let play = some.then(|| play_btn(app, 48.0, &app.route, 1.0));
    let head = Row::new().push(play).push(title).spacing(8).align_y(Center);
    let head = bar(head.into(), theme::limit(color, theme::DEEP));
    let cols = cols.filter(|_| off > list_y(app) - HEAD - 64.0);
    let cols = cols.map(|c| table_head(app, c, 0.0));
    let cols = cols.map(|c| container(mid(c)).style(fill(ELEVATED, 0.0)));
    Some(column![head].push(cols).into())
}
