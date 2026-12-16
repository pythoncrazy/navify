use super::*;

pub const PLAYING_PANEL: u8 = 1;
pub const QUEUE_PANEL: u8 = 2;
pub const DEVICE_PANEL: u8 = 3;
pub const ADD_PANEL: u8 = 4;
const QUEUE_ROW: f32 = 64.0;

fn panel_head<'a>(title: impl Into<El<'a>>, panel: u8) -> El<'a> {
    let close = tool_btn(icon(icon::X, 20.0), Message::Panel(panel));
    let head = across![8; container(title).width(Fill), close];
    head.height(64).padding([0, 16]).into()
}

fn panel_card<'a>(content: Column<'a, Message>) -> Container<'a, Message> {
    container(content.padding(16).width(Fill)).style(fill(ELEVATED, 8.0))
}

fn follow_small<'a>(app: &App, id: &str) -> El<'a> {
    follow_btn(app, id, app.find_artist(id).is_some_and(|a| a.starred))
}

fn about_artist<'a>(app: &'a App, id: &'a str, name: El<'a>, width: f32) -> El<'a> {
    let head = container(bold("About the artist", 16.0)).padding(16);
    let photo = format!("w:{}", app.artist_cover(id));
    let photo = app.covers.get(&photo, app.bucket(width));
    let around = Padding::new(16.0).top(either(photo.is_some(), 16.0, 0.0));
    let (top, face): (El, _) = if let Some(handle) = photo {
        let photo = image(handle).width(Fill).height(width * 0.6);
        let photo = photo.border_radius(border::Radius::new(8.0).bottom(0.0));
        let shadow = gradient::Linear::new(PI).add_stop(0.0, BG.scale_alpha(0.5));
        let shadow = fill(shadow.add_stop(1.0, CLEAR), 0.0);
        let photo = photo.content_fit(ContentFit::Cover);
        (stack![photo, head.width(Fill).style(shadow)].into(), None)
    } else {
        let face = cover(app, app.artist_cover(id), 80.0, true);
        let face = container(face).padding(padding::bottom(8));
        (head.into(), Some(face))
    };
    let counts = app.find_artist(id).map(|artist| {
        Column::with_children(artist_counts(artist).map(|count| sub(count, 16.0).into()))
    });
    let counts = across![0; down![0; counts].width(Fill), follow_small(app, id)];
    let info = app.data::<Info>(&format!("info:{id}"));
    let biography = info.map(|info| plain(&info.biography));
    let biography = biography.filter(|b| !b.is_empty()).map(|b| {
        let lines = container(sub(b, 14.0).line_height(1.4));
        lines.max_height(59.0).clip(true)
    });
    let body = down![8; face, name, counts, biography].width(Fill);
    let card = container(down![0; top, body.padding(around)]).style(fill(ELEVATED, 8.0));
    btn(card, Message::Modal(id.into(), ARTIST_DETAILS)).into()
}

fn credits<'a>(app: &'a App, song: &'a Song) -> Container<'a, Message> {
    let all = more_link("Show all", Message::Modal(song.id.clone(), SONG_DETAILS));
    let main = song.artists.first().map(|a| &a.id);
    let rows = song.artists.iter().take(5).map(|a| {
        let role = either(Some(&a.id) == main, "Main Artist", "Featured Artist");
        let name = btn(txt(&*a.name, 16.0), go("artist", &a.id));
        across![8; down![0; name, sub(role, 14.0)].width(Fill), follow_small(app, &a.id)].into()
    });
    let head = across![0; bold("Credits", 16.0).width(Fill), all];
    panel_card(down![0; head].extend(rows).spacing(16))
}

fn lyrics_preview<'a>(app: &'a App, song: &'a Song) -> Option<El<'a>> {
    let (lyrics, line, ..) = lyric_place(app, song)?;
    let lines = lyrics.lines[line.unwrap_or(0)..].iter();
    let lines = lines.filter(|(_, text)| !text.is_empty()).take(3);
    let color = head_color(app, &song.cover);
    let (pale, low) = (theme::pale(color), theme::limit(color, theme::DEEP));
    let lines = lines.map(|(_, text)| bold(text, 24.0).color(pale).into());
    let shade = bands(&[(0.0, low.scale_alpha(0.0)), (1.0, low)]);
    let shade = container(container(shade).height(32)).align_bottom(Fill);
    let lines = stack![Column::with_children(lines).spacing(8), shade];
    let lines = container(lines).max_height(100.0).clip(true);
    let body = down![8; bold("Lyrics preview", 16.0), lines];
    let style = theme::btn([low; 3], [TEXT; 3], 8.0);
    let open = Message::Nav("lyrics".into());
    Some(press(container(body.padding(16).width(Fill)), 0, style, open).into())
}

pub fn now_playing(app: &App) -> El<'_> {
    let width = app.right_w() - 32.0;
    let Some(song) = app.current_song() else {
        let open = Message::Nav("search".into());
        let search = press(bold("Search", 14.0), [7, 16], theme::accent(), open);
        let body = down![24; bold("Find something to play", 24.0), search];
        return container(body.align_x(Center)).center(Fill).into();
    };
    let is_station = !song.url.is_empty();
    let starred = app.is_starred(&song.id, song.starred);
    let title = theme::ulink(&*song.title, width - 40.0, 24.0, Bold, TEXT, album_of(song));
    let lines = down![0; title, artists_line(&song.artists, 16.0, width - 40.0, SUB)];
    let heart = (!is_station).then(|| heart_btn(SONG, &song.id, starred, 16.0));
    let info = across![0; lines.width(Fill), container(heart).padding(padding::right(-8.0))];
    let lead = song.artists.first().map(|lead| (&lead.id, &*lead.name));
    let (lead_id, lead_name) = lead.unwrap_or((&song.artist_id, &song.artist));
    let about = app.lead_artist().map(|id| {
        let name = btn(bold(lead_name, 16.0), go("artist", lead_id));
        about_artist(app, id, name.into(), width)
    });
    let next = app.queue.get(app.real_at(app.index + 1)).map(|next| {
        let open = more_link("Open queue", Message::Panel(QUEUE_PANEL));
        let row = queue_row(app, next, Some(app.index + 1), width - 32.0);
        panel_card(down![12; row![bold("Next in queue", 16.0).width(Fill), open], row])
    });
    let body = down![16;
        cover(app, &song.cover, width, false), info.padding(padding::top(2).bottom(8)),
        lyrics_preview(app, song), about,
        (!is_station && !song.artists.is_empty()).then(|| credits(app, song)), next
    ];
    let body = body.padding(Padding::new(16.0).top(0));
    let source = either(app.queue_name.is_empty(), &*song.album, &*app.queue_name);
    let source = ell(source, app.right_w() - 64.0, 16.0, Bold);
    down![0; panel_head(source, PLAYING_PANEL), scroll(body)].into()
}

pub fn recent(app: &App) -> impl Iterator<Item = &Song> {
    let server = app.data::<SongsPage>("songs:recent");
    let server = server.into_iter().flat_map(|(songs, _)| songs);
    let server = server.filter(|s| !app.recent.iter().any(|r| r.id == s.id));
    app.recent.iter().chain(server).take(50)
}

fn queue_menu(song: &Song, place: Option<usize>) -> Message {
    if !song.url.is_empty() {
        return Message::Noop;
    }
    let Some(place) = place else {
        return open_menu(MenuKind::Song(vec![song.clone()], None));
    };
    let id = song.id.clone();
    task(move |a| {
        let song = a.queue.get(a.real_at(place)).filter(|s| s.id == id);
        let Some(song) = song.cloned() else {
            return iced::Task::none();
        };
        let id = id.clone();
        let remove = task(move |a| {
            let is_same = |&n: &usize| a.queue.get(a.real_at(n)).is_some_and(|s| s.id == id);
            let mut places = std::iter::once(place).chain(a.index + 1..a.queue.len());
            iced::Task::batch(
                places
                    .find(is_same)
                    .map(|n| a.update(Message::RemoveFromQueue(n))),
            )
        });
        let remove = (place != a.index).then_some(("Remove from queue", remove));
        a.update(open_menu(MenuKind::Song(vec![song], remove)))
    })
}

fn queue_row<'a>(app: &'a App, song: &'a Song, place: Option<usize>, width: f32) -> El<'a> {
    let (current, tag, play) = match place {
        Some(n) => {
            let tag = format!("q{}", n - app.index);
            (n == app.index, tag, Message::PlayQueue(n))
        }
        None => (
            app.current_song().is_some_and(|s| s.id == song.id),
            format!("q:{song:p}"),
            Message::Play(vec![song.clone()], 0, "Recently played".into()),
        ),
    };
    let play = either(current, Message::Toggle, play);
    let hot = hovered(app, &tag);
    let glyph = icon(play_icon(app, current), 20.0);
    let over = hot.then(|| shade(glyph, 48.0, 4.0, play.clone()));
    let art = stack![cover(app, &song.cover, 48.0, false), over];
    let remove = place.filter(|_| hot && !current);
    let remove = remove.map(|n| icon_btn(icon::X, 14.0, Message::RemoveFromQueue(n)));
    let title = ell(&*song.title, width - 100.0, 16.0, Medium);
    let title = title.color(either(current, ACCENT, TEXT));
    let lines = down![2; title, byline(song, width - 100.0, SUB)];
    let line = across![12; art, lines.width(Fill), remove];
    let movable = place.filter(|&n| n > app.index && app.panel == QUEUE_PANEL);
    let target = app.queue_drag.filter(|&(_, to)| Some(to) == movable);
    let is_above = target.is_some_and(|(from, to)| to < from);
    let is_below = target.is_some_and(|(from, to)| to > from);
    let mark = |on: bool| on.then(|| theme::block(Fill, 2, ACCENT, 1.0));
    let space = |on| either(on, 6.0, 8.0);
    let around = Padding::new(8.0).top(space(is_above));
    let line = container(line).padding(around.bottom(space(is_below)));
    let line = line.style(theme::wash(either(hot, 0.1, 0.0)));
    let line = mouse_area(down![0; mark(is_above), line, mark(is_below)]).on_double_click(play);
    let line = line.on_right_press(queue_menu(song, place));
    let line = track_hover(line, tag.clone(), None);
    let Some(n) = movable else { return line.into() };
    let enter = act(move |a| {
        (a.hover, a.queue_drag) = (Some(tag.clone()), a.queue_drag.map(|(from, _)| (from, n)));
    });
    let line = line.on_enter(enter);
    line.on_press(act(move |a| a.queue_drag = Some((n, n))))
        .into()
}

pub fn device_panel(app: &App) -> El<'_> {
    let selected = &app.cfg.settings.device;
    let (current, others): (Vec<_>, Vec<_>) =
        devices(app).into_iter().partition(|(id, _)| id == selected);
    let name = current.into_iter().next().map(|(_, name)| name);
    let name = txt(name.unwrap_or_else(|| selected.clone()), 16.0);
    let current = row![icon(icon::LAPTOP, 24.0).color(ACCENT), name.color(ACCENT)];
    let current = container(current.spacing(12).align_y(Center)).padding([0, 20]);
    let current = current.height(64).align_y(Center).width(Fill);
    let current = current.style(fill(ELEVATED, 8.0));
    let empty = others.is_empty();
    let title = either(empty, "No other devices found", "Select another device");
    let title = container(bold(title, 16.0)).padding(Padding::new(20.0).top(24).bottom(12));
    let rows = others.into_iter().map(|(id, name)| {
        let line = row![icon(icon::DEVICE, 24.0), txt(name, 16.0)].spacing(12);
        let select = set(|s, id| s.device = id, id);
        let line = press(line.align_y(Center), 12, theme::track(0.0), select);
        line.width(Fill).into()
    });
    let rows = Column::with_children(rows).padding([0, 8]);
    let body = down![0; container(current).padding(Padding::from([0, 8]).top(8)), title, rows];
    let head = panel_head(bold("Connect", 16.0), DEVICE_PANEL);
    down![0; head, scroll(body.padding(padding::bottom(16)))].into()
}

pub fn add_panel(app: &App) -> El<'_> {
    let head = panel_head(bold("Add to playlist", 16.0), ADD_PANEL);
    let Some((playlist, songs)) = own_playlist(app) else {
        return head;
    };
    let field = song_finder(app, "pladd", 500.0).size(16);
    let field = container(field.padding(Padding::new(12.0).left(16)));
    let has_find = app
        .song_finder
        .as_ref()
        .is_some_and(|q| !q.trim().is_empty());
    let label = (!has_find && add_songs(app).next().is_some())
        .then(|| container(sub("Recently played", 14.0)).padding(Padding::new(16.0).bottom(8)));
    let width = app.right_w() - 152.0;
    let rows = add_songs(app).map(|song| {
        let is_added = songs.iter().any(|s| s.id == song.id);
        let add = || Message::AddToPlaylist(playlist.id.clone(), vec![song.id.clone()]);
        let glyph = theme::saved(is_added, 16.0).center();
        let add = square(glyph, 32.0, theme::link(SUB), (!is_added).then(add));
        let art = cover(app, &song.cover, 48.0, false);
        let line = row![media(art, &song.title, &*song.artist, width, TEXT), add];
        let line = container(line.spacing(12).align_y(Center)).padding(8);
        let line = hot_row(app, format!("add:{}", song.id), line);
        container(line).padding([0, 8]).into()
    });
    let list = scroll(down![0; label, Column::with_children(rows)].padding(padding::bottom(16)));
    down![0; head, field.padding([8, 16]), list].into()
}

pub fn queue_panel(app: &App) -> El<'_> {
    let tabs = [("Queue", false), ("Recently played", true)].map(|(label, recent)| {
        let (color, line) = either(app.recent_tab == recent, (TEXT, ACCENT), (SUB, CLEAR));
        let label = bold(label, 14.0).wrapping(text::Wrapping::None);
        let tab = down![6; label, theme::block(Fill, 2, line, 1.0)];
        let show = task(move |a| {
            a.recent_tab = recent;
            a.history()
        });
        link_btn(tab.padding(padding::top(8)).width(Shrink), color, show).into()
    });
    let tabs = Row::with_children(tabs).spacing(24);
    let head = container(panel_head(tabs, QUEUE_PANEL)).padding(padding::left(3));
    if !app.recent_tab && app.queue.is_empty() {
        let hint = "Click \"Add to queue\" in the menu of a song to show it here.";
        let glyph = Some(icon(icon::LINES, 32.0).into());
        let title = bold("Add to your queue", 24.0);
        let none = empty_state(glyph, title, sub(hint, 16.0), "Find something to play");
        return down![0; head, container(none).padding([0, 22]).center(Fill)].into();
    }
    let width = app.right_w() - 16.0;
    let list = match app.recent_tab {
        true => recent_list(app, width),
        false => queue_list(app, width),
    };
    let shown = (app.queue_y / QUEUE_ROW) as usize;
    let list = scroll(list.padding(Padding::new(8.0).top(0)));
    let list = list.id("queue").on_scroll(move |v| {
        let offset = v.absolute_offset().y;
        let same = (offset / QUEUE_ROW) as usize == shown;
        either(same, Message::Noop, act(move |a| a.queue_y = offset))
    });
    down![0; head, list].into()
}

fn queue_rows<'a>(app: &App, above: f32, count: usize, row: impl Fn(usize) -> El<'a>) -> El<'a> {
    let height = (app.view_size().1 - 208.0).max(64.0);
    let top = (app.queue_y - above).min((count as f32 * QUEUE_ROW - height).max(0.0));
    long_list((top, height), QUEUE_ROW, count, 6, row)
}

fn note<'a>(label: impl text::IntoFragment<'a>) -> Container<'a, Message> {
    container(sub(label, 14.0)).padding(8)
}

fn recent_list(app: &App, width: f32) -> Column<'_, Message> {
    let songs: Vec<_> = recent(app).collect();
    let row = |n: usize| queue_row(app, songs[n], None, width);
    let none = songs.is_empty().then(|| note("You did not play a track."));
    down![0; queue_rows(app, 0.0, songs.len(), row), none]
}

fn queue_list(app: &App, width: f32) -> Column<'_, Message> {
    let first = app.index + 1;
    let left = app.queue.len().saturating_sub(first);
    let count = left.min(100);
    let list = queue_rows(app, 154.0, count, |n| {
        let place = first + n;
        queue_row(app, &app.queue[app.real_at(place)], Some(place), width)
    });
    let above = Padding::new(8.0).top(16);
    let current = app.current_song().map(|song| {
        let title = ell("Now playing", width - 16.0, 16.0, Bold);
        down![0; container(title).padding(above), queue_row(app, song, Some(app.index), width)]
    });
    let next = (count > 0).then(|| {
        let title = match app.queue_name.is_empty() {
            true => "Next in queue".into(),
            false => format!("Next from: {}", app.queue_name),
        };
        let title = ell(title, width - 116.0, 16.0, Bold).width(Fill);
        let clear = more_link("Clear queue", task(App::q_clear));
        container(across![0; title, clear]).padding(above)
    });
    let more = (left > count).then(|| note(format!("{} more songs", left - count)));
    down![0; current, next, list, more]
}
