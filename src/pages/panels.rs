use iced::widget::column;

use super::*;

pub const PLAYING_PANEL: u8 = 1;
pub const QUEUE_PANEL: u8 = 2;
pub const DEVICE_PANEL: u8 = 3;
pub const ADD_PANEL: u8 = 4;
const QUEUE_ROW: f32 = 64.0;

fn panel_head<'a>(title: impl Into<El<'a>>, panel: u8) -> El<'a> {
    let close = tool_btn(icon(icon::X, 20.0), Message::Panel(panel));
    let head = row![container(title).width(Fill), close].spacing(8);
    head.align_y(Center).height(64).padding([0, 16]).into()
}

fn section<'a>(title: &'a str, link: El<'a>) -> Row<'a, Message> {
    row![bold(title, 16.0).width(Fill), link]
}

fn panel_card<'a>(content: Column<'a, Message>) -> Container<'a, Message> {
    let content = container(content.padding(16).width(Fill));
    content.style(fill(ELEVATED, 8.0))
}

fn follow_small<'a>(app: &App, id: &str) -> El<'a> {
    let starred = app.find_artist(id).is_some_and(|a| a.starred);
    follow_btn(app, id, starred)
}

fn about_artist<'a>(app: &'a App, id: &'a str, name: El<'a>, width: f32) -> El<'a> {
    let head = || container(bold("About the artist", 16.0)).padding(16);
    let photo = format!("w:{}", app.artist_cover(id));
    let photo = app.covers.get(&photo, app.bucket(width));
    let has_photo = photo.is_some();
    let top: El = match photo {
        Some(handle) => {
            let photo = image(handle).width(Fill).height(width * 0.6);
            let photo = photo.border_radius(border::Radius::new(8.0).bottom(0.0));
            let shadow = gradient::Linear::new(PI)
                .add_stop(0.0, Color::BLACK.scale_alpha(0.5))
                .add_stop(1.0, Color::TRANSPARENT);
            let head = head().width(Fill).style(fill(shadow, 0.0));
            stack![photo.content_fit(ContentFit::Cover), head].into()
        }
        None => head().into(),
    };
    let face = (!has_photo).then(|| {
        let face = cover(app, app.artist_cover(id), 80.0, true);
        container(face).padding(padding::bottom(8))
    });
    let counts = app.find_artist(id).map(|a| {
        let counts = [(a.album_count, "album"), (a.song_count, "song")];
        let counts = counts.into_iter().filter(|(count, _)| *count > 0);
        Column::with_children(counts.map(|(n, word)| sub(plural(n, word), 16.0).into()))
    });
    let counts = row![column![counts].width(Fill), follow_small(app, id)];
    let biography = app.data::<Info>(&format!("info:{id}"));
    let biography = biography.map(|info| plain(&info.biography));
    let biography = biography.filter(|b| !b.is_empty()).map(|b| {
        let lines = container(sub(b, 14.0).line_height(1.4));
        lines.max_height(59.0).clip(true)
    });
    let body = column![face, name, counts.align_y(Center), biography];
    let around = Padding::new(16.0).top(if has_photo { 16.0 } else { 0.0 });
    let body = body.spacing(8).width(Fill).padding(around);
    let card = container(column![top, body]).style(fill(ELEVATED, 8.0));
    btn(card, Message::Modal(id.into(), ARTIST_DETAILS)).into()
}

fn credits<'a>(app: &'a App, song: &'a Song) -> Container<'a, Message> {
    let all = more_link("Show all", Message::Modal(song.id.clone(), SONG_DETAILS));
    let main = song.artists.first().map(|a| &a.id);
    let rows = song.artists.iter().take(5).map(|a| {
        let role = match Some(&a.id) == main {
            true => "Main Artist",
            false => "Featured Artist",
        };
        let name = btn(txt(&*a.name, 16.0), go("artist", &a.id));
        let lines = column![name, sub(role, 14.0)].width(Fill);
        let line = row![lines, follow_small(app, &a.id)].spacing(8);
        line.align_y(Center).into()
    });
    let head = section("Credits", all).align_y(Center);
    panel_card(column![head].extend(rows).spacing(16))
}

fn lyrics_preview<'a>(app: &'a App, song: &'a Song) -> Option<El<'a>> {
    let place = lyric_place(app, song)?;
    let lines = place.lyrics.lines[place.line.unwrap_or(0)..].iter();
    let lines = lines.filter(|(_, text)| !text.is_empty()).take(3);
    let color = head_color(app, &song.cover);
    let (pale, low) = (theme::pale(color), theme::limit(color, theme::DEEP));
    let lines = lines.map(|(_, text)| bold(text, 24.0).color(pale).into());
    let shade = bands(&[(0.0, low.scale_alpha(0.0)), (1.0, low)]);
    let shade = container(container(shade).height(32)).align_bottom(Fill);
    let lines = stack![Column::with_children(lines).spacing(8), shade];
    let lines = container(lines).max_height(100.0).clip(true);
    let body = column![bold("Lyrics preview", 16.0), lines].spacing(8);
    let card = button(container(body.padding(16).width(Fill)))
        .padding(0)
        .style(theme::btn([low; 3], [TEXT; 3], 8.0))
        .on_press(Message::Nav("lyrics".into()));
    Some(card.into())
}

pub fn now_playing(app: &App) -> El<'_> {
    let width = app.right_w() - 32.0;
    let Some(song) = app.current_song() else {
        let search = button(bold("Search", 14.0))
            .padding([7, 16])
            .style(theme::accent)
            .on_press(Message::Nav("search".into()));
        let body = column![bold("Find something to play", 24.0), search].spacing(24);
        return container(body.align_x(Center)).center(Fill).into();
    };
    let is_station = !song.url.is_empty();
    let starred = app.is_starred(&song.id, song.starred);
    let title = theme::ulink(&*song.title, width - 40.0, 24.0, Bold, TEXT, album_of(song));
    let lines = column![title, artists_line(&song.artists, 16.0, width - 40.0, SUB)];
    let heart = (!is_station).then(|| heart_btn(SONG, &song.id, starred, 16.0));
    let heart = container(heart).padding(padding::right(-8.0));
    let info = row![lines.width(Fill), heart].align_y(Center);
    let (lead_id, lead_name) = match song.artists.first() {
        Some(lead) => (&lead.id, &*lead.name),
        None => (&song.artist_id, &*song.artist),
    };
    let about = app.lead_artist().map(|id| {
        let name = btn(bold(lead_name, 16.0), go("artist", lead_id));
        about_artist(app, id, name.into(), width)
    });
    let next = app.queue.get(app.real_at(app.index + 1)).map(|next| {
        let open = more_link("Open queue", Message::Panel(QUEUE_PANEL));
        let row = queue_row(app, next, Some(app.index + 1), width - 32.0);
        panel_card(column![section("Next in queue", open), row].spacing(12))
    });
    let body = column![
        cover(app, &song.cover, width, false),
        info.padding(padding::top(2).bottom(8)),
        lyrics_preview(app, song),
        about,
        (!is_station && !song.artists.is_empty()).then(|| credits(app, song)),
        next
    ];
    let body = body.spacing(16).padding(Padding::new(16.0).top(0));
    let source = if app.source.is_empty() {
        &*song.album
    } else {
        &*app.source
    };
    let source = ell(source, app.right_w() - 64.0, 16.0, Bold);
    column![panel_head(source, PLAYING_PANEL), scroll(body)].into()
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
            let found = places.find(is_same);
            iced::Task::batch(found.map(|n| a.update(Message::QDel(n))))
        });
        let remove = (place != a.index).then_some(("Remove from queue", remove));
        a.update(open_menu(MenuKind::Song(vec![song], remove)))
    })
}

fn queue_row<'a>(app: &'a App, song: &'a Song, place: Option<usize>, width: f32) -> El<'a> {
    let (current, tag, play) = match place {
        Some(n) => (
            n == app.index,
            format!("q{}", n - app.index),
            Message::PlayQueue(n),
        ),
        None => (
            app.current_song().is_some_and(|s| s.id == song.id),
            format!("q:{song:p}"),
            Message::Play(vec![song.clone()], 0, "Recently played".into()),
        ),
    };
    let play = if current { Message::Toggle } else { play };
    let hot = hovered(app, &tag);
    let over = hot.then(|| shade(play_icon(app, current), 4.0, play.clone()));
    let art = stack![cover(app, &song.cover, 48.0, false), over];
    let remove = place.filter(|_| hot && !current);
    let remove = remove.map(|n| icon_btn(icon::X, 14.0, Message::QDel(n)));
    let title = ell(&*song.title, width - 100.0, 16.0, Medium);
    let title = title.color(if current { ACCENT } else { TEXT });
    let lines = column![title, byline(song, width - 100.0, SUB)];
    let line = row![art, lines.spacing(2).width(Fill), remove];
    let line = line.spacing(12).align_y(Center);
    let movable = place.filter(|&n| n > app.index && app.panel == QUEUE_PANEL);
    let target = app.qmove.filter(|&(_, to)| Some(to) == movable);
    let is_above = target.is_some_and(|(from, to)| to < from);
    let is_below = target.is_some_and(|(from, to)| to > from);
    let mark = |on: bool| on.then(|| theme::block(Fill, 2, ACCENT, 1.0));
    let space = |on: bool| if on { 6.0 } else { 8.0 };
    let around = Padding::new(8.0)
        .top(space(is_above))
        .bottom(space(is_below));
    let line = container(line).padding(around);
    let line = line.style(theme::wash(if hot { 0.1 } else { 0.0 }));
    let line = mouse_area(column![mark(is_above), line, mark(is_below)]);
    let line = line.on_double_click(play);
    let line = line.on_right_press(queue_menu(song, place));
    let Some(n) = movable else {
        return track_hover(line, tag, None).into();
    };
    let enter = act({
        let tag = tag.clone();
        move |a| {
            a.hover = Some(tag.clone());
            if let Some((_, to)) = &mut a.qmove {
                *to = n;
            }
        }
    });
    let line = track_hover(line, tag, None).on_enter(enter);
    line.on_press(act(move |a| a.qmove = Some((n, n)))).into()
}

pub fn device_panel(app: &App) -> El<'_> {
    let selected = &app.cfg.settings.device;
    let (current, others): (Vec<_>, Vec<_>) =
        devices(app).into_iter().partition(|(id, _)| id == selected);
    let name = current.into_iter().next().map(|(_, name)| name);
    let name = txt(name.unwrap_or_else(|| selected.clone()), 16.0);
    let current = row![icon(icon::LAPTOP, 24.0).color(ACCENT), name.color(ACCENT)];
    let current = container(current.spacing(12).align_y(Center))
        .padding([0, 20])
        .height(64)
        .align_y(Center)
        .width(Fill)
        .style(fill(ELEVATED, 8.0));
    let title = match others.is_empty() {
        true => "No other devices found",
        false => "Select another device",
    };
    let rows = others.into_iter().map(|(id, name)| {
        let line = row![icon(icon::DEVICE, 24.0), txt(name, 16.0)].spacing(12);
        button(line.align_y(Center))
            .padding(12)
            .width(Fill)
            .style(theme::track(0.0))
            .on_press(set(|s, id| s.device = id, id))
            .into()
    });
    let body = column![
        container(current).padding(Padding::from([0, 8]).top(8)),
        container(bold(title, 16.0)).padding(Padding::new(20.0).top(24).bottom(12)),
        Column::with_children(rows).padding([0, 8])
    ];
    let head = panel_head(bold("Connect", 16.0), DEVICE_PANEL);
    column![head, scroll(body.padding(padding::bottom(16)))].into()
}

pub fn add_panel(app: &App) -> El<'_> {
    let head = panel_head(bold("Add to playlist", 16.0), ADD_PANEL);
    let Some((playlist, songs)) = own_playlist(app) else {
        return head;
    };
    let field = song_finder(app, "pladd", 500.0).size(16);
    let field = container(field.padding(Padding::new(12.0).left(16)));
    let has_find = app.pl_more.as_ref().is_some_and(|q| !q.trim().is_empty());
    let label = (!has_find && add_songs(app).next().is_some()).then(|| {
        let label = container(sub("Recently played", 14.0));
        label.padding(Padding::new(16.0).bottom(8))
    });
    let width = app.right_w() - 152.0;
    let rows = add_songs(app).map(|song| {
        let is_added = songs.iter().any(|s| s.id == song.id);
        let add = || Message::PlAdd(playlist.id.clone(), vec![song.id.clone()]);
        let add = theme::square(theme::saved(is_added, 16.0).center(), 32.0)
            .style(theme::link(SUB))
            .on_press_maybe((!is_added).then(add));
        let art = cover(app, &song.cover, 48.0, false);
        let line = row![media(art, &song.title, &*song.artist, width, TEXT), add];
        let line = container(line.spacing(12).align_y(Center)).padding(8);
        let line = hot_row(app, format!("add:{}", song.id), line);
        container(line).padding([0, 8]).into()
    });
    let list = column![label, Column::with_children(rows)];
    let list = scroll(list.padding(padding::bottom(16)));
    column![head, field.padding([8, 16]), list].into()
}

fn queue_tab<'a>(app: &App, label: &'static str, recent: bool) -> El<'a> {
    let (color, line) = match app.recent_tab == recent {
        true => (TEXT, ACCENT),
        false => (SUB, CLEAR),
    };
    let label = bold(label, 14.0).wrapping(text::Wrapping::None);
    let tab = column![label, theme::block(Fill, 2, line, 1.0)].spacing(6);
    button(tab.padding(padding::top(8)).width(Shrink))
        .padding(0)
        .style(theme::link(color))
        .on_press(task(move |a| {
            a.recent_tab = recent;
            a.history()
        }))
        .into()
}

pub fn queue_panel(app: &App) -> El<'_> {
    let tabs = row![
        queue_tab(app, "Queue", false),
        queue_tab(app, "Recently played", true)
    ];
    let head = container(panel_head(tabs.spacing(24), QUEUE_PANEL));
    let head = head.padding(padding::left(3));
    if !app.recent_tab && app.queue.is_empty() {
        let hint = "Click \"Add to queue\" in the menu of a song to show it here.";
        let none = empty_state(
            Some(icon(icon::LINES, 32.0).into()),
            bold("Add to your queue", 24.0),
            sub(hint, 16.0),
            "Find something to play",
        );
        let none = container(none).padding([0, 22]).center(Fill);
        return column![head, none].into();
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
        match (offset / QUEUE_ROW) as usize == shown {
            true => Message::Noop,
            false => act(move |a| a.queue_y = offset),
        }
    });
    column![head, list].into()
}

fn queue_window(app: &App, above: f32, count: usize) -> std::ops::Range<usize> {
    let height = (app.view_size().1 - 208.0).max(64.0);
    let last = (count as f32 * QUEUE_ROW - height).max(0.0);
    let top = (app.queue_y - above).min(last);
    rows_between(top, top + height, QUEUE_ROW, count, 6)
}

fn note<'a>(label: String) -> Container<'a, Message> {
    container(sub(label, 14.0)).padding(8)
}

fn recent_list(app: &App, width: f32) -> Column<'_, Message> {
    let songs: Vec<_> = recent(app).collect();
    let count = songs.len();
    let shown = queue_window(app, 0.0, count);
    let rows = songs[shown.clone()].iter();
    let rows = rows.map(|s| queue_row(app, s, None, width));
    let none = (count == 0).then(|| note("You did not play a track.".into()));
    column![gaps(shown, count, QUEUE_ROW, rows), none]
}

fn queue_list(app: &App, width: f32) -> Column<'_, Message> {
    let first = app.index + 1;
    let left = app.queue.len().saturating_sub(first);
    let count = left.min(100);
    let shown = queue_window(app, 154.0, count);
    let rows = shown.clone().map(|n| {
        let place = first + n;
        queue_row(app, &app.queue[app.real_at(place)], Some(place), width)
    });
    let above = Padding::new(8.0).top(16);
    let current = app.current_song().map(|song| {
        let title = ell("Now playing", width - 16.0, 16.0, Bold);
        let row = queue_row(app, song, Some(app.index), width);
        column![container(title).padding(above), row]
    });
    let next = (count > 0).then(|| {
        let title = match app.source.is_empty() {
            true => "Next in queue".into(),
            false => format!("Next from: {}", app.source),
        };
        let title = ell(title, width - 116.0, 16.0, Bold).width(Fill);
        let clear = more_link("Clear queue", task(App::q_clear));
        container(row![title, clear].align_y(Center)).padding(above)
    });
    let more = (left > count).then(|| note(format!("{} more songs", left - count)));
    let list = gaps(shown, count, QUEUE_ROW, rows);
    column![current, next, list, more]
}
