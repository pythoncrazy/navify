use super::*;
use iced::widget::column;

pub fn now_playing<'a>(app: &'a App) -> El<'a> {
    let w = app.right_w() - 32.0;
    let Some(s) = app.current_song() else {
        let go = button(bold("Search", 14.0)).padding([7, 16]);
        let go = go.style(theme::accent);
        let go = go.on_press(Message::Nav("search".into()));
        let col = column![bold("Find something to play", 24.0), go].spacing(24);
        return container(col.align_x(Center)).center(Fill).into();
    };
    let starred = app.is_starred(&s.id, s.starred);
    let lead = s.artists.first();
    let artist = bold(lead.map_or(&*s.artist, |a| &a.name), 16.0);
    let artist = btn(artist, go("artist", lead.map_or(&s.artist_id, |a| &a.id)));
    let radio = !s.url.is_empty();
    let title = theme::ulink(&*s.title, w - 40.0, 24.0, Bold, TEXT, album_of(s));
    let next = app.queue.get(app.real_at(app.index + 1)).map(|n| {
        let m = Message::Panel(2);
        let open = theme::ulink("Open queue", f32::INFINITY, 14.0, Bold, SUB, m);
        let head = row![bold("Next in queue", 16.0).width(Fill), open];
        let row = queue_row(app, n, Some(app.index + 1), w - 32.0);
        let c = column![head, row].spacing(12).padding(16).width(Fill);
        container(c).style(fill(ELEVATED, 8.0))
    });
    let lines = column![title, artists_line(&s.artists, 16.0, w - 40.0, SUB)];
    let heart = (!radio).then(|| heart_btn(2, &s.id, starred, 16.0));
    let heart = container(heart).padding(padding::right(-8.0));
    let info = row![lines.width(Fill), heart].align_y(Center);
    let info = info.padding(padding::top(2).bottom(8));
    let follow = |id: &str| {
        let on = app.find_artist(id).is_some_and(|a| a.starred);
        let on = app.star_state(0, id).unwrap_or(on);
        let label = bold(["Follow", "Following"][usize::from(on)], 14.0);
        pill(label, Message::Star(0, vec![id.into()], !on))
    };
    let about = app.lead_artist().map(|id| {
        let head = || container(bold("About the artist", 16.0)).padding(16);
        let pic = app
            .covers
            .get(&format!("w:{}", app.artist_cover(id)), app.bucket(w));
        let pic = pic.map(|h| {
            let r = iced::border::Radius::new(8.0).bottom(0.0);
            let img = image(h).width(Fill).height(w * 0.6).border_radius(r);
            let img = img.content_fit(iced::ContentFit::Cover);
            let shade = head().width(Fill).style(|_| {
                let g = iced::gradient::Linear::new(std::f32::consts::PI);
                let g = g.add_stop(0.0, Color::BLACK.scale_alpha(0.5));
                container::Style::default().background(g.add_stop(1.0, Color::TRANSPARENT))
            });
            stack![img, shade]
        });
        let bio = app.data::<Info>(&format!("info:{id}"));
        let bio = bio.map(|i| plain(&i.biography));
        let bio = bio.filter(|b| !b.is_empty()).map(|b| {
            let b = sub(b, 14.0).line_height(1.4);
            container(b).max_height(59.0).clip(true)
        });
        let stats = app.find_artist(id).map(|a| {
            let lines = [(a.album_count, "album"), (a.song_count, "song")];
            let lines = lines.into_iter().filter(|x| x.0 > 0);
            let lines = lines.map(|(n, t)| sub(plural(n, t), 16.0).into());
            Column::with_children(lines)
        });
        let stats = row![column![stats].width(Fill), follow(id)].align_y(Center);
        let face = pic.is_none().then(|| {
            let face = cover(app, app.artist_cover(id), 80.0, true);
            container(face).padding(padding::bottom(8))
        });
        let body = column![face, artist, stats]
            .push(bio)
            .spacing(8)
            .width(Fill);
        let body = body.padding(Padding::new(16.0).top([0.0, 16.0][usize::from(pic.is_some())]));
        let top = pic.map_or_else(|| El::from(head()), El::from);
        let c = container(column![top, body]).style(fill(ELEVATED, 8.0));
        btn(c, Message::Modal(id.into(), 6))
    });
    let credits = (!radio && !s.artists.is_empty()).then(|| {
        let all = Message::Modal(s.id.clone(), 5);
        let all = theme::ulink("Show all", f32::INFINITY, 14.0, Bold, SUB, all);
        let head = row![bold("Credits", 16.0).width(Fill), all].align_y(Center);
        let lead = |id: &str| s.artists.first().is_some_and(|a| &*a.id == id);
        let rows = s.artists.iter().take(5).map(|a| -> El<'a> {
            let role = ["Featured Artist", "Main Artist"][usize::from(lead(&a.id))];
            let name = btn(txt(&*a.name, 16.0), go("artist", &a.id));
            let lines = column![name, sub(role, 14.0)].width(Fill);
            row![lines, follow(&a.id)].spacing(8).align_y(Center).into()
        });
        let c = column![head].extend(rows).spacing(16).padding(16);
        container(c.width(Fill)).style(fill(ELEVATED, 8.0))
    });
    let preview = lyric_at(app, s).map(|(l, cur, _, _)| {
        let lines = l.lines[cur.unwrap_or(0)..].iter();
        let lines = lines.filter(|x| !x.1.is_empty()).take(3);
        let bg = head_color(app, &s.cover);
        let (fg, bg) = (theme::pale(bg), theme::limit(bg, theme::DEEP));
        let lines = lines.map(|(_, t)| bold(t, 24.0).color(fg).into());
        let fade = container(container(bands(&[(0.0, bg.scale_alpha(0.0)), (1.0, bg)])).height(32));
        let lines = stack![Column::from_iter(lines).spacing(8)].push(fade.align_bottom(Fill));
        let lines = container(lines).max_height(100.0).clip(true);
        let body = column![bold("Lyrics preview", 16.0), lines];
        let body = container(body.spacing(8).padding(16).width(Fill));
        let b = button(body).padding(0);
        let b = b.style(theme::btn([bg; 3], [TEXT; 3], 8.0));
        b.on_press(Message::Nav("lyrics".into()))
    });
    let art = cover(app, &s.cover, w, false);
    let body = column![art, info, preview, about, credits, next];
    let body = body.spacing(16).padding(Padding::new(16.0).top(0));
    let src = [&*app.source, &s.album][usize::from(app.source.is_empty())];
    let head = panel_head(ell(src, app.right_w() - 64.0, 16.0, Bold), 1);
    column![head, scroll(body)].into()
}

pub fn recent(app: &App) -> impl Iterator<Item = &Song> {
    let server = app.data::<(Vec<Song>, usize)>("songs:recent");
    let server = server.map_or(&[][..], |p| &p.0[..]).iter();
    let server = server.filter(|s| !app.recent.iter().any(|r| r.id == s.id));
    app.recent.iter().chain(server).take(50)
}

pub(super) fn panel_head<'a>(title: impl Into<El<'a>>, n: u8) -> El<'a> {
    let title = container(title).width(Fill);
    let r = row![title, tool_btn(i(i::X, 20.0), Message::Panel(n))].spacing(8);
    let r = r.align_y(Center);
    r.height(64).padding([0, 16]).into()
}

pub(super) fn queue_row<'a>(app: &'a App, s: &'a Song, n: Option<usize>, w: f32) -> El<'a> {
    let playing = || app.current_song().is_some_and(|x| x.id == s.id);
    let cur = n.map_or_else(playing, |i| i == app.index);
    let tag = n.map_or_else(|| format!("q:{s:p}"), |i| format!("q{}", i - app.index));
    let hot = app.hover.as_deref() == Some(tag.as_str());
    let dbl = match (cur, n) {
        (true, _) => Message::Toggle,
        (_, Some(i)) => Message::PlayQueue(i),
        _ => Message::Play(vec![s.clone()], 0, "Recently played".into()),
    };
    let art = cover(app, &s.cover, 48.0, false);
    let art = match hot {
        true => stack![art, shade(play_icon(app, cur), 4.0, dbl.clone())].into(),
        false => art,
    };
    let x = n
        .filter(|_| hot && !cur)
        .map(|i0| icon_btn(i::X, 14.0, Message::QDel(i0)));
    let fg = if cur { ACCENT } else { TEXT };
    let lines = column![
        ell(&*s.title, w - 100.0, 16.0, Medium).color(fg),
        byline(s, w - 100.0, SUB)
    ];
    let r = row![art, lines.spacing(2).width(Fill)].push(x);
    let r = r.spacing(12).align_y(Center);
    let menu = match n {
        _ if !s.url.is_empty() => Message::Noop,
        None => Message::Menu(Box::new(MenuKind::Song(vec![s.clone()], None))),
        Some(i) => {
            let id = s.id.clone();
            task(move |a| {
                let Some(song) = a.queue.get(a.real_at(i)).filter(|s| s.id == id) else {
                    return iced::Task::none();
                };
                let songs = vec![song.clone()];
                let id = id.clone();
                let remove = task(move |a| {
                    let same = |&n: &usize| a.queue.get(a.real_at(n)).is_some_and(|s| s.id == id);
                    let mut rows = std::iter::once(i).chain(a.index + 1..a.queue.len());
                    iced::Task::batch(rows.find(same).map(|n| a.update(Message::QDel(n))))
                });
                let remove = (i != a.index).then_some(("Remove from queue", remove));
                a.update(Message::Menu(Box::new(MenuKind::Song(songs, remove))))
            })
        }
    };
    let movable = n.filter(|&n| n > app.index && app.panel == 2);
    let to = app.qmove.filter(|&(f, t)| f != t && Some(t) == movable);
    let line = |on: bool| on.then(|| theme::block(Fill, 2, ACCENT, 1.0));
    let (up, down) = to.map_or((false, false), |(f, t)| (t < f, t > f));
    let pad = Padding::new(8.0).top(8.0 - 2.0 * f32::from(up));
    let pad = pad.bottom(8.0 - 2.0 * f32::from(down));
    let r = container(r).padding(pad);
    let r = r.style(theme::wash([0.0, 0.1][usize::from(hot)]));
    let r = column![line(up), r, line(down)];
    let r = hov(mouse_area(r).on_double_click(dbl), tag.clone(), None);
    let r = match movable {
        Some(n) => r
            .on_press(act(move |a| a.qmove = Some((n, n))))
            .on_enter(act(move |a| {
                a.hover = Some(tag.clone());
                if let Some(m) = &mut a.qmove {
                    m.1 = n;
                }
            })),
        None => r,
    };
    r.on_right_press(menu).into()
}

pub fn device_panel(app: &App) -> El<'_> {
    let cur = &app.cfg.settings.device;
    let (on, others): (Vec<_>, Vec<_>) = devices(app).into_iter().partition(|d| &d.0 == cur);
    let name = on.into_iter().next().map_or_else(|| cur.clone(), |d| d.1);
    let name = txt(name, 16.0).color(ACCENT);
    let card = row![i(i::LAPTOP, 24.0).color(ACCENT), name].spacing(12);
    let card = container(card.align_y(Center)).padding([0, 20]);
    let card = card.height(64).align_y(Center).width(Fill);
    let card = card.style(fill(ELEVATED, 8.0));
    let title = ["Select another device", "No other devices found"][usize::from(others.is_empty())];
    let title = container(bold(title, 16.0)).padding(Padding::new(20.0).top(24).bottom(12));
    let rows = others.into_iter().map(|(id, name)| {
        let r = row![i(i::DEVICE, 24.0), txt(name, 16.0)].spacing(12);
        let b = button(r.align_y(Center)).padding(12).width(Fill);
        let b = b.style(theme::track(0.0));
        b.on_press(set(|s, v| s.device = v, id)).into()
    });
    let card = container(card).padding(Padding::from([0, 8]).top(8));
    let list = column![card, title, Column::with_children(rows).padding([0, 8])];
    let head = panel_head(bold("Connect", 16.0), 3);
    column![head, scroll(list.padding(padding::bottom(16)))].into()
}

pub fn add_panel(app: &App) -> El<'_> {
    let head = panel_head(bold("Add to playlist", 16.0), 4);
    let Some((p, have)) = own_pl(app) else {
        return head;
    };
    let q = app.pl_more.as_deref().unwrap_or("");
    let style = theme::input([ELEVATED; 2], [ELEVATED; 2], [0.0; 2], 500.0);
    let field = find_input(q, "pladd").size(16);
    let field = field.padding(Padding::new(12.0).left(16));
    let field = container(field.style(style)).padding([8, 16]);
    let label = (q.trim().is_empty() && add_songs(app).next().is_some())
        .then(|| container(sub("Recently played", 14.0)).padding(Padding::new(16.0).bottom(8)));
    let w = app.right_w() - 152.0;
    let rows = add_songs(app).map(|s| {
        let on = have.iter().any(|x| x.id == s.id);
        let add = theme::sq(theme::saved(on, 16.0).center(), 32.0).style(theme::link(SUB));
        let add =
            add.on_press_maybe((!on).then(|| Message::PlAdd(p.id.clone(), vec![s.id.clone()])));
        let art = cover(app, &s.cover, 48.0, false);
        let r = row![media(art, &s.title, &*s.artist, w, TEXT), add].spacing(12);
        let r = container(r.align_y(Center)).padding(8);
        let r = hot_row(app, format!("add:{}", s.id), r);
        container(r).padding([0, 8]).into()
    });
    let list = column![label, Column::with_children(rows)].padding(padding::bottom(16));
    column![head, field, scroll(list)].into()
}

pub fn queue_panel<'a>(app: &'a App) -> El<'a> {
    let w = app.right_w() - 16.0;
    let note = |t: String| container(sub(t, 14.0)).padding(8);
    let tab = |t: &'static str, on: bool| {
        let edge = theme::block(Fill, 2, [CLEAR, ACCENT][usize::from(on)], 1.0);
        let b = column![bold(t, 14.0).wrapping(text::Wrapping::None), edge];
        let b = b.spacing(6).padding(padding::top(8)).width(Shrink);
        let b = button(b).padding(0);
        let b = b.style(theme::link([SUB, TEXT][usize::from(on)]));
        b.on_press(task(move |a| {
            a.recent_tab = t != "Queue";
            a.history()
        }))
    };
    let tabs = row![
        tab("Queue", !app.recent_tab),
        tab("Recently played", app.recent_tab)
    ];
    let head = container(panel_head(tabs.spacing(24), 2)).padding(padding::left(3));
    if !app.recent_tab && app.queue.is_empty() {
        let hint = "Click \"Add to queue\" in the menu of a song to show it here.";
        let body = blank(
            Some(i(i::LINES, 32.0).into()),
            bold("Add to your queue", 24.0),
            sub(hint, 16.0),
            "Find something to play",
        );
        let body = container(body).padding([0, 22]).center(Fill);
        return column![head, body].into();
    }
    let y = app.queue_y;
    let height = (app.view_size().1 - 208.0).max(64.0);
    let window = |top: f32, n: usize| {
        let y = top.min((n as f32 * 64.0 - height).max(0.0));
        span(y, y + height, 64.0, n, 6)
    };
    let panel = move |list: Column<'a, Message>| -> El<'a> {
        let list = list.padding(Padding::new(8.0).top(0));
        let scroll = scroll(list).id("queue").on_scroll(move |v| {
            let off = v.absolute_offset().y;
            match (off / 64.0) as usize == (y / 64.0) as usize {
                true => Message::Noop,
                false => act(move |a| a.queue_y = off),
            }
        });
        El::from(column![head, scroll])
    };
    if app.recent_tab {
        let past: Vec<_> = recent(app).collect();
        let n = past.len();
        let (lo, hi) = window(y, n);
        let rows = past[lo..hi].iter().map(|s| queue_row(app, s, None, w));
        let empty = (n == 0).then(|| note("You did not play a track.".into()));
        return panel(column![gaps(lo, hi, n, 64.0, rows), empty]);
    }
    let start = app.index + 1;
    let left = app.queue.len().saturating_sub(start);
    let n = left.min(100);
    let (lo, hi) = window(y - 154.0, n);
    let rows =
        (start + lo..start + hi).map(|i| queue_row(app, &app.queue[app.real_at(i)], Some(i), w));
    let next = gaps(lo, hi, n, 64.0, rows);
    let title = |t: String| {
        let t = container(ell(t, w - 16.0, 16.0, Bold));
        t.padding(Padding::new(8.0).top(16))
    };
    let from = match app.source.is_empty() {
        true => "Next in queue".into(),
        false => format!("Next from: {}", app.source),
    };
    let now = app.current_song();
    let now = now.map(|s| queue_row(app, s, Some(app.index), w));
    let now = now.map(|r| column![title("Now playing".into()), r]);
    let m = task(App::q_clear);
    let clear = theme::ulink("Clear queue", f32::INFINITY, 14.0, Bold, SUB, m);
    let from = row![ell(from, w - 116.0, 16.0, Bold).width(Fill), clear].align_y(Center);
    let from = container(from).padding(Padding::new(8.0).top(16));
    let list = column![now, (n > 0).then_some(from), next];
    panel(list.push((left > n).then(|| note(format!("{} more songs", left - n)))))
}
