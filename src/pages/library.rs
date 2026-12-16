use super::*;
use iced::widget::column;

pub fn plain(html: &str) -> String {
    let parts = html.split('<').enumerate();
    let parts = parts.map(|(n, p)| [p, p.split_once('>').map_or("", |x| x.1)][usize::from(n > 0)]);
    parts.collect::<String>().trim().to_string()
}

pub fn public(app: &App) -> impl Iterator<Item = &Playlist> {
    let pls = app.data::<Lib>("lib").map_or(&[][..], |l| &l.playlists[..]);
    pls.iter().filter(|p| p.public && app.owns(p))
}

pub(super) fn profile(app: &App) -> Option<El<'_>> {
    let (artists, songs) = app.data::<(Vec<Artist>, Vec<Song>)>("profile")?;
    let user = app.session.as_ref().map_or("", |s| s.server.user.as_str());
    let k = app.grid().0;
    let head = |t, all| {
        let hint = container(sub("Only visible to you", 14.0)).padding([0.0, PAD]);
        column![heading(t, all), hint].spacing(4)
    };
    let cards = artists.iter().take(k).map(|a| artist_card(app, a));
    let cards = container(Row::with_children(cards)).padding([0, 12]);
    let top = (!artists.is_empty()).then(|| column![head("Top artists", None), cards].spacing(8));
    let c = cols(app, true, false, songs.len());
    let rows = songs.iter().enumerate();
    let rows =
        rows.map(|(n, s)| container(track(app, s, n, "profile", c, false)).padding([0.0, PAD]));
    let rows = Column::with_children(rows.map(Into::into));
    let tracks = (!songs.is_empty())
        .then(|| column![head("Top tracks", Some("songs:frequent".into())), rows].spacing(17));
    let pls = public(app).collect::<Vec<_>>();
    let cards = pls.iter().take(k).map(|p| playlist_card(app, p));
    let shelf = shelf("Public Playlists", None, cards);
    let body = column![top, tracks, shelf].spacing(40);
    let body = body.padding(padding::top(17).bottom(PAD * 2.0));
    let p = Page {
        art: avatar(user, art_px(app)).into(),
        kind: "Profile",
        title: user,
        meta: sub(plural(pls.len() as u32, "Public Playlist"), 14.0)
            .color(TEXT)
            .into(),
        color: initial(user).1,
        extra: vec![tip(
            tool_btn(i(i::SETTINGS, 28.0), Message::Nav("settings".into())),
            "Go to settings",
            iced::widget::tooltip::Position::Top,
        )],
    };
    Some(page(app, p, body.into()))
}

pub(super) fn library<'a>(app: &'a App, kind: &str, arg: &'a str) -> El<'a> {
    const SORTS: [(&str, &str); 7] = [
        ("newest", "Recently added"),
        ("recent", "Recently played"),
        ("frequent", "Most played"),
        ("name", "Name"),
        ("artist", "Artist"),
        ("year", "Year"),
        ("random", "Random"),
    ];
    let cur = if arg.is_empty() { "newest" } else { arg };
    let chips = (kind == "albums").then(|| {
        let chips = SORTS.map(|(k, name)| theme::chip_btn(name, cur == k, go("albums", k)));
        Row::with_children(chips).spacing(8)
    });
    let title = match kind {
        "genre" => arg,
        "artists" => "Artists",
        _ => "Albums",
    };
    let (cols, cw) = app.grid();
    let g = |n, f: &dyn Fn(usize) -> El<'a>| grid(app, n, cols, cw + 52.0, grid_y(app), f);
    let cards = if kind == "artists" {
        let rows = app.listed(&app.route, |t| &t.0);
        rows.map(|v| g(v.len(), &|n| artist_card(app, v.at(n))))
    } else {
        app.listed(&app.route, |t| &t.1).map(|v| {
            g(v.len(), &|n| {
                let a = v.at(n);
                album_card(app, a, a.artist.as_ref())
            })
        })
    };
    if kind == "genre" {
        let gs = app.data::<Vec<Genre>>("genres");
        let n = gs.and_then(|g| g.iter().position(|x| x.name == arg));
        let c = theme::hue(n.unwrap_or_else(|| arg.bytes().map(usize::from).sum()));
        let h = grid_y(app) - PAD - 40.0;
        let head = container(huge(arg, app.main_w() - 2.0 * PAD)).padding(PAD);
        let head = head.width(Fill).height(h).align_bottom(h);
        let head = back(&[(0.0, c), (1.0, theme::limit(c, theme::DEEP))], 0.0, head);
        let title = container(heading("Albums", None)).height(32);
        let body = column![Space::new().height(PAD), title, Space::new().height(8)];
        let body = body.push(cards).width(Fill);
        return column![head, fade(theme::dim(c, 0.4), 232.0, body)].into();
    }
    let head = column![bold(title, 32.0)].push(chips).spacing(16);
    let head = container(head).padding(Padding::new(PAD).top(72).bottom(0));
    let head = head.height(grid_y(app));
    column![head, cards].into()
}

pub(super) fn folders<'a>(app: &'a App) -> El<'a> {
    let (w, rh) = (app.main_w() - 2.0 * PAD - 80.0, app.row_h());
    let dir = |c: char, name: &'a str, url: &'a str, m: Message| -> El<'a> {
        let on = !url.is_empty() && app.current_song().is_some_and(|s| *s.url == *url);
        let fg = [TEXT, ACCENT][usize::from(on)];
        let ic = container(i(c, 20.0).color(SUB).center()).center(rh - 16.0);
        let row = media(ic.style(fill(ELEVATED, 4.0)).into(), name, url, w, fg);
        let b = button(row).padding([8, 16]).width(Fill).height(rh);
        b.style(theme::track(0.0)).on_press(m).into()
    };
    let artists = app.data::<Vec<Artist>>(&app.route);
    let artists = artists.map_or(&[][..], |v| &v[..]);
    let radio = app.data::<Vec<Song>>(&app.route);
    let radio = radio.map(|v| ("Radio stations", &v[..]));
    let dir_data = app.data::<(String, Vec<Song>)>(&app.route);
    let dir_data = dir_data.map(|(n, v)| (n.as_str(), &v[..])).or(radio);
    let (name, songs) = dir_data.unwrap_or(("Folders", &[][..]));
    let c = cols(app, false, false, songs.len());
    let (n, (off, view)) = (artists.len() + songs.len(), app.scroll());
    let (lo, hi) = span(off - DIR_Y, off - DIR_Y + view, rh, n, 6);
    let items = (lo..hi).map(|k| match k.checked_sub(artists.len()) {
        None => {
            let a = &artists[k];
            dir(i::FOLDER, &a.name, "", go("folder", &a.id))
        }
        Some(j) if songs[j].is_dir => {
            dir(i::FOLDER, &songs[j].title, "", go("folder", &songs[j].id))
        }
        Some(j) if !songs[j].url.is_empty() => {
            let s = &songs[j];
            let play = Message::Play(vec![s.clone()], 0, s.title.to_string());
            dir(i::RADIO, &s.title, &s.url, play)
        }
        Some(j) => track(app, &songs[j], j, &app.route, c, false),
    });
    let list = gaps(lo, hi, n, rh, items);
    let title = ell(name, app.main_w() - 2.0 * PAD, 32.0, Bold);
    let title = container(title).padding(Padding::new(PAD).top(72));
    let title = title.height(DIR_Y);
    column![title, container(list).padding(Padding::new(PAD).top(0))].into()
}
