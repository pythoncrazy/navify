use super::*;
use iced::widget::column;

pub(super) const DISC_HEAD: f32 = 136.0 + 34.0 + HEAD;
pub(super) const GROUPS: [(&str, &str); 4] = [
    ("all", "Popular releases"),
    ("album", "Albums"),
    ("single", "Singles and EPs"),
    ("compilation", "Compilations"),
];

pub(super) fn kind(a: &Album) -> (&'static str, &'static str) {
    let t = |k: &str| a.release_types.iter().any(|x| x.eq_ignore_ascii_case(k));
    match () {
        _ if a.compilation || t("compilation") => ("Compilation", "compilation"),
        _ if t("single") => ("Single", "single"),
        _ if t("ep") => ("EP", "single"),
        _ => ("Album", "album"),
    }
}

pub(super) fn year_kind(a: &Album) -> String {
    match a.year {
        0 => kind(a).0.into(),
        y => format!("{y}{DOT}{}", kind(a).0),
    }
}

pub(super) fn shelf_rows(albums: &[Album], n: usize, chip: u8) -> Vec<usize> {
    let rows = 0..albums.len();
    if chip == 0 {
        let ranks = rows.map(|i| Some(u8::from(i != 0)));
        return crate::api::top(albums, n, ranks, |a| a.play_count).collect();
    }
    let group = GROUPS[chip as usize].0;
    rows.filter(|&i| kind(&albums[i]).1 == group)
        .take(n)
        .collect()
}

pub(super) fn disc_args(app: &App) -> Option<(&str, &str, &Artist, &[Album])> {
    let arg = app.route.strip_prefix("discography:")?;
    let (id, f) = arg.split_once(':').unwrap_or((arg, "all"));
    let (a, albums) = app.data::<(Artist, Vec<Album>)>(&format!("artist:{id}"))?;
    Some((id, f, a, albums))
}

pub(super) fn disc_order(app: &App, albums: &[Album], f: &str) -> Arc<Vec<usize>> {
    let key = app.key_of(&app.route);
    let (name, old) = (app.disc_name, app.disc_old);
    let page = app.page(&key).expect("artist page");
    let same = |(g, n, o): &(String, bool, bool)| (g.as_str(), *n, *o) == (f, name, old);
    App::page_index(page, &app.disc_order, same, || {
        let mut idx: Vec<_> = (0..albums.len())
            .filter(|&i| f == "all" || kind(&albums[i]).1 == f)
            .collect();
        if name {
            idx.sort_by_cached_key(|&i| albums[i].name.to_lowercase());
        }
        if old {
            idx.reverse();
        }
        ((f.into(), name, old), idx)
    })
}

pub(super) fn disc_rows<'a>(
    app: &'a App,
    albums: &'a [Album],
    f: &str,
) -> impl Iterator<Item = (f32, f32, &'a Album)> + 'a {
    let idx = disc_order(app, albums, f);
    let cache = app.cache.iter().map(|(k, v)| (k, &v.1)).chain(&app.seeds);
    let lengths: HashMap<_, _> = cache
        .filter_map(|(k, v)| {
            let id = k.strip_prefix("album:")?;
            let n = v.downcast_ref::<(Album, Vec<Song>)>()?.1.len();
            (n > 0).then_some((id, n))
        })
        .collect();
    let mut y = grid_y(app);
    let rh = app.row_h();
    (0..idx.len()).map(move |i| {
        let a = &albums[idx[i]];
        let n = lengths
            .get(a.id.as_ref())
            .copied()
            .unwrap_or(a.song_count as usize);
        let h = DISC_HEAD + n as f32 * rh + 64.0;
        y += h;
        (y - h, h, a)
    })
}

pub(crate) fn disc_keys(app: &App) -> Vec<String> {
    let Some((_, f, _, albums)) = disc_args(app).filter(|_| !app.cfg.settings.disc_grid) else {
        return Vec::new();
    };
    let (off, view) = app.scroll();
    disc_rows(app, albums, f)
        .take_while(|(y, _, _)| *y < off + 2.0 * view)
        .filter(|(y, h, _)| y + h > off - view)
        .map(|(_, _, a)| format!("album:{}", a.id))
        .collect()
}

pub(super) fn disc_label(f: &str) -> &'static str {
    let g = GROUPS.iter().skip(1).find(|g| g.0 == f);
    g.map_or("All", |g| g.1)
}

pub fn disc_x(app: &App) -> f32 {
    let f = disc_args(app).map_or("all", |d| d.1);
    let order = ["Release date", "Name"][usize::from(app.disc_name)];
    let w = |s| theme::width(s, 14.0, Normal);
    app.lib_w() + 16.0 + (app.pane_w() + app.main_w()) / 2.0
        - PAD
        - w(order)
        - 24.0
        - 16.0
        - w(disc_label(f))
        - 18.0
        - 8.0
}

pub(super) fn disc_tools<'a>(app: &'a App, a: &'a Artist, id: &str, f: &str) -> El<'a> {
    let open = app.menu_is(&MenuKind::Disc);
    let caret = [theme::fill::CARET, theme::fill::CARET_UP][usize::from(open)];
    let filter = row![txt(disc_label(f), 14.0), theme::filled(caret, 14.0)].spacing(4);
    let fg = [SUB, TEXT][usize::from(open)];
    let menu = Message::Menu(Box::new(MenuKind::Disc));
    let filter = link_btn(filter.align_y(Center), fg, menu);
    let view = [i::LIST, i::GRID][usize::from(app.cfg.settings.disc_grid)];
    let order = ["Release date", "Name"][usize::from(app.disc_name)];
    let order = picker(app, MenuKind::View, order, view);
    let w = app.main_w() - 2.0 * PAD - 280.0;
    let name = theme::ulink(&*a.name, w, 24.0, Bold, TEXT, go("artist", id));
    let r = row![name, Space::new().width(Fill), filter, order];
    r.spacing(16).align_y(Center).into()
}

pub(super) fn discography(app: &App) -> Option<El<'_>> {
    let (id, f, a, albums) = disc_args(app)?;
    let head = container(disc_tools(app, a, id, f));
    let head = head.padding(Padding::new(PAD).top(68).bottom(0));
    let head = head.height(grid_y(app));
    if app.cfg.settings.disc_grid {
        let idx = disc_order(app, albums, f);
        let card = |n: usize| {
            let a = &albums[idx[n]];
            album_card(app, a, year_kind(a))
        };
        let (cols, cw) = app.grid();
        let g = grid(app, idx.len(), cols, cw + 52.0, grid_y(app), card);
        return Some(column![head, g].into());
    }
    let (off, view) = app.scroll();
    let (mut gap, mut col) = (0.0, Column::new().push(head));
    for (y, h, al) in disc_rows(app, albums, f) {
        if y + h < off - 200.0 || y > off + view + 200.0 {
            gap += h;
        } else {
            col = col.push(Space::new().height(gap));
            col = col.push(release(app, al, y));
            gap = 0.0;
        }
    }
    Some(col.push(Space::new().height(gap)).into())
}

pub(super) fn release<'a>(app: &'a App, al: &'a Album, y: f32) -> El<'a> {
    let key = format!("album:{}", al.id);
    let songs = app.data::<(Album, Vec<Song>)>(&key).map(|x| &x.1[..]);
    let songs = songs.filter(|s| !s.is_empty());
    let n = songs.map_or(al.song_count as usize, <[Song]>::len);
    let c = cols(app, true, false, n);
    let ((off, view), top) = (app.scroll(), y + DISC_HEAD);
    let (lo, hi) = span(off - top, off + view - top, app.row_h(), n, 6);
    let year = (al.year > 0).then(|| al.year.to_string());
    let count = Some(plural(al.song_count, "song"));
    let meta = [Some(kind(al).0.to_string()), year, count];
    let meta = meta.into_iter().flatten().collect::<Vec<_>>().join(DOT);
    let nw = app.main_w() - 3.0 * PAD - 168.0;
    let on = app.star_state(1, &al.id).unwrap_or(al.starred);
    let open = Message::Nav(key.clone());
    let art = link_btn(cover(app, &al.cover, 136.0, false), TEXT, open.clone());
    let on_ctx = app.ctx == key && app.current_song().is_some();
    let play = i(play_icon(app, on_ctx), 14.0).color(BG);
    let play = theme::sq(play.center(), 32.0);
    let play = play.style(theme::btn([TEXT; 3], [BG; 3], 16.0));
    let play = play.on_press(match on_ctx {
        true => Message::Toggle,
        false => Message::PlayCtx(key.clone(), 0),
    });
    let menu = dots(MenuKind::Album(Box::new(al.clone())));
    let heart = container(heart_btn(1, &al.id, on, 24.0)).width(24);
    let acts = row![play, heart, container(menu).width(24)].spacing(16);
    let name = theme::ulink(&*al.name, nw, 32.0, Bold, TEXT, open);
    let info = column![name, sub(meta, 14.0), Space::new().height(Fill)];
    let info = info.push(acts.align_y(Center)).spacing(8).height(136);
    let info = info.padding(padding::bottom(8));
    let head = row![art, info].spacing(PAD);
    let tagged = songs.is_some_and(|v| v.iter().all(|s| s.track > 0));
    let rows = (lo..hi).map(|k| -> El<'a> {
        let Some(s) = songs else {
            let r = row![blk(16.0, 14.0, 4.0), blk(240.0, 14.0, 4.0)].spacing(16);
            let r = container(r.align_y(Center)).padding([0.0, PAD + 16.0]);
            return r.center_y(app.row_h()).into();
        };
        let t = track(app, &s[k], k, &key, c, tagged);
        container(t).padding([0.0, PAD]).into()
    });
    let head = head.padding(Padding::from([0.0, PAD]).left(PAD + 32.0));
    let head = head.height(136);
    let head = column![head, Space::new().height(34)];
    let list = gaps(lo, hi, n, app.row_h(), rows);
    let head = head.push(table_head(app, c, 16.0)).push(list);
    head.push(Space::new().height(64)).into()
}

pub(super) fn artist(app: &App) -> Option<El<'_>> {
    let key = app.route.as_str();
    let data = app.page(key)?;
    let (a, albums) = data.downcast_ref::<(Artist, Vec<Album>)>()?;
    let id = &key["artist:".len()..];
    let top = app.data::<Vec<Song>>(&format!("top:{id}"));
    let top = top.map_or(&[][..], |v| &v[..]);
    let info = app.data::<Info>(&format!("info:{id}"));
    let counts = [(a.album_count, "album"), (a.song_count, "song")];
    let counts = counts.into_iter().filter(|x| x.0 > 0);
    let counts = counts.map(|(n, w)| plural(n, w));
    let counts = counts.collect::<Vec<_>>().join(DOT);
    let on = app.star_state(0, &a.id).unwrap_or(a.starred);
    let all = app.popular_all;
    let n = if all { 10 } else { 5 }.min(top.len());
    let w = app.main_w() - 2.0 * PAD;
    let parts = ((w + PAD) / 204.0).floor();
    let newest = albums.first().filter(|_| parts >= 6.0 && !top.is_empty());
    let cut = newest.map_or(0.0, |_| 3.0 * (w + PAD) / parts);
    let plays_end = (0.664 * (w - cut) + 21.5).min(0.577 * (w - cut) + 102.0);
    let c3 = (plays_end - 186.0, 120.0, 0.0, 18.0);
    let more = (top.len() > 5).then(|| {
        let label = bold(if all { "Show less" } else { "See more" }, 14.0);
        let b = button(label).padding(16).style(theme::link(SUB));
        let b = b.on_press(act(|a| a.popular_all = !a.popular_all));
        container(b).padding(Padding::from([0.0, PAD]).bottom(19))
    });
    let rows = top.iter().take(n).enumerate();
    let rows = rows.map(|(k, s)| track(app, s, k, key, c3, false));
    let edge = padding::left(PAD).right(if newest.is_some() { 0.0 } else { PAD });
    let rows = rows.map(|t| container(t).padding(edge).into());
    let rows = Column::with_children(rows).push(more);
    let popular = column![heading("Popular", None), rows];
    let k = app.grid().0;
    let options = (k, app.disc_chip);
    let choices = App::page_index(
        data,
        &app.shelf,
        |o| *o == options,
        || {
            let groups = GROUPS.map(|(g, _)| g == "all" || albums.iter().any(|x| kind(x).1 == g));
            (options, (groups, shelf_rows(albums, k, app.disc_chip)))
        },
    );
    let chips = GROUPS.iter().enumerate().filter(|(i, _)| choices.0[*i]);
    let chips = chips.map(|(n, (_, l))| {
        let m = act(move |a| a.disc_chip = n as u8);
        theme::chip_btn(l, app.disc_chip as usize == n, m)
    });
    let latest = |n: usize, x: &Album| match (n, app.disc_chip) {
        (0, 0) => format!("Latest Release{DOT}{}", kind(x).0),
        _ => year_kind(x),
    };
    let shelf_cards = choices.1.iter().map(|&i| &albums[i]).enumerate();
    let shelf_cards = shelf_cards.map(|(n, x)| album_card(app, x, latest(n, x)));
    let all = format!("discography:{id}:{}", GROUPS[app.disc_chip as usize].0);
    let chips = container(Row::with_children(chips).spacing(8)).padding([0.0, PAD]);
    let discog = column![heading("Discography", Some(all)), chips];
    let discog = discog
        .push(container(Row::with_children(shelf_cards)).padding(Padding::from([0, 12]).top(4)));
    let similar = info.map_or(&[][..], |i| &i.similar[..]).iter().take(k);
    let similar = similar.map(|x| artist_card(app, x));
    let similar = shelf("Similar artists", None, similar);
    let appears = app.data::<Vec<Album>>(&format!("appears:{id}"));
    let appears = appears.into_iter().flatten().take(k);
    let appears = appears.map(|x| album_card(app, x, year_kind(x)));
    let about = info.filter(|i| !i.biography.is_empty()).map(|info| {
        let w = about_w(app);
        let pic = app.image(&about_key(app, a), 640).map(|h| {
            let img = image(h).width(w).height(516).border_radius(8.0);
            img.content_fit(iced::ContentFit::Fill)
        });
        let shade = container(Space::new()).width(w).height(516).style(|_| {
            let g = iced::gradient::Linear::new(std::f32::consts::PI);
            let g = g.add_stop(0.0, CLEAR).add_stop(1.0, BG.scale_alpha(0.7));
            container::Style::default()
                .background(g)
                .border(iced::border::rounded(8.0))
        });
        let plays = (a.play_count > 0)
            .then(|| bold(format!("{} plays", fmt_n(a.play_count as usize)), 16.0));
        let bio = container(txt(plain(&info.biography), 16.0)).max_height(63.0);
        let bio = bio.clip(true);
        let text = container(column![plays, bio].spacing(8)).padding(40);
        let text = text.max_width(672);
        let text = container(text).width(w).height(516).align_bottom(516);
        let base = theme::block(w, 516, theme::MENU, 8.0);
        let card = btn(stack![base, pic, shade, text], Message::Modal(id.into(), 6));
        column![heading("About", None), container(card).padding([0.0, PAD])].spacing(8)
    });
    let pick = newest.map(|x| {
        let px = app.grid().1 - 24.0;
        let tw = cut - px - 40.0;
        let meta = column![ell(&*x.name, tw, 16.0, Bold), sub(year_kind(x), 14.0)].spacing(4);
        let body = row![cover(app, &x.cover, px, false), meta].spacing(16);
        let b = button(body.align_y(Center)).padding(12).width(Fill);
        let b = b.style(theme::track(0.0)).on_press(go("album", &x.id));
        let b = container(b).padding([0.0, PAD - 12.0]);
        column![heading("Latest release", None), b]
            .spacing(8)
            .width(Fill)
    });
    let popular = (!top.is_empty()).then(|| {
        let left = popular.spacing(18).width(w + PAD + edge.right - cut);
        row![left].push(pick).padding(padding::top(5))
    });
    let discog = (!albums.is_empty()).then(|| discog.spacing(14));
    let body = column![popular, discog, similar, shelf("Appears On", None, appears)];
    let body = body.push(about).spacing(40);
    let body = body.padding(padding::bottom(PAD * 2.0));
    let banner = banner(app);
    let follow = if on { "Following" } else { "Follow" };
    let follow = pill(
        bold(follow, 14.0),
        Message::Star(0, vec![a.id.clone()], !on),
    );
    let p = Page {
        art: if banner.is_some() {
            Space::new().into()
        } else {
            cover(app, &a.cover, art_px(app), true)
        },
        kind: "",
        title: &a.name,
        meta: sub(counts, 14.0).color(TEXT).into(),
        color: head_color(app, banner.as_deref().unwrap_or(&a.cover)),
        extra: vec![follow, dots(MenuKind::Artist(a.clone()))],
    };
    Some(page(app, p, body.into()))
}

pub(super) fn about_w(app: &App) -> f32 {
    ((2.0 * (app.main_w() - 2.0 * PAD) - 24.0) / 3.0).max(372.0)
}

pub fn about_key(app: &App, a: &Artist) -> String {
    format!("b{}:{}", (about_w(app) / 51.6).round(), a.cover)
}
