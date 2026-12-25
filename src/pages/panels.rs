use super::*;
use iced::widget::Scrollable;
use std::sync::atomic::Ordering::Relaxed;

const QUEUE_ROW: f32 = 64.0;

fn panel_head<'a>(title: impl Into<El<'a>>, panel: u8) -> El<'a> {
    let close = tool_btn(icon(icon::X, 20.0), Message::Panel(panel));
    let head = across![8; container(title).width(Fill), close];
    head.height(64).padding([0, 16]).into()
}

fn panel_card<'a>(content: Column<'a, Message>) -> Container<'a, Message> {
    container(content.padding(16).width(Fill)).style(fill(ELEVATED, 8.0))
}

fn follow_btn<'a>(app: &App, id: &str) -> El<'a> {
    let starred = app.find_artist(id).is_some_and(|a| a.starred);
    heart_btn(app, ARTIST, id, starred, 0.0)
}

fn about_artist<'a>(app: &'a App, id: &'a str, name: &'a str, width: f32) -> El<'a> {
    let head = container(bold("About the artist", 16.0)).padding(16);
    let face = app.artist_cover(id);
    let photo = app.image(&format!("w:{face}"), app.bucket(width));
    let around = Padding::new(16.0).top(either(photo.is_some(), 16.0, 0.0));
    let (top, face): (El, _) = if let Some(handle) = photo {
        let photo = wide_photo(handle, width * 0.6, border::top(8)).content_fit(ContentFit::Cover);
        let shadow = fill(theme::gradient(PI, BG.scale_alpha(0.5), CLEAR), 0.0);
        (stack![photo, head.width(Fill).style(shadow)].into(), None)
    } else {
        let face = cover(app, face, 80.0, true);
        let face = container(face).padding(padding::bottom(8));
        (head.into(), Some(face))
    };
    let counts = app.find_artist(id).map(|artist| {
        Column::with_children(artist_counts(artist).map(|count| sub(count, 16.0).into()))
    });
    let counts = across![0; down![0; counts].width(Fill), follow_btn(app, id)];
    let info = app.data::<Info>(&format!("info:{id}"));
    let biography = info.map(|info| plain(&info.biography));
    let biography = biography.filter(|b| !b.is_empty()).map(|b| {
        let lines = container(sub(b, 14.0).line_height(1.4));
        lines.max_height(59.0).clip(true)
    });
    let name = bold(name, 16.0).wrapping(text::Wrapping::WordOrGlyph);
    let body = down![8; face, btn(name, go("artist", id)), counts, biography].width(Fill);
    let card = container(down![0; top, body.padding(around)]).style(fill(ELEVATED, 8.0));
    btn(card, Message::Modal(id.into(), modal::ARTIST)).into()
}

fn credits<'a>(app: &'a App, song: &'a Song) -> Container<'a, Message> {
    let all = more_link("Show all", Message::Modal(song.id.clone(), modal::SONG));
    let main = song.artists.first().map(|a| &a.id);
    let rows = song.artists.iter().take(5).map(|a| {
        let role = either(Some(&a.id) == main, "Main Artist", "Featured Artist");
        let name = txt(&*a.name, 16.0).wrapping(text::Wrapping::WordOrGlyph);
        let name = btn(name, go("artist", &a.id));
        let follow = (!a.id.is_empty()).then(|| follow_btn(app, &a.id));
        across![8; down![0; name, sub(role, 14.0)].width(Fill), follow].into()
    });
    let head = across![0; bold("Credits", 16.0).width(Fill), all];
    panel_card(down![0; head].extend(rows).spacing(16))
}

fn lyrics_preview<'a>(app: &'a App, song: &'a Song) -> Option<El<'a>> {
    let LyricPlace {
        lyrics,
        line,
        synced,
        ..
    } = lyric_place(app, song)?;
    let now = line.filter(|_| synced).map(|n| lyrics.lines[n].0);
    let lines = lyrics.lines[line.unwrap_or(0)..].iter();
    let lines = lines.filter(|(_, text)| !text.is_empty()).take(3);
    let color = head_color(app, &song.cover);
    let (pale, low) = (theme::pale(color), theme::deep(color));
    let lines = lines.map(|(time, line)| {
        let color = either(now == Some(*time), TEXT, pale);
        let line = bold(line, 24.0).wrapping(text::Wrapping::WordOrGlyph);
        line.color(color).into()
    });
    let shade = bands(&[(0.0, low.scale_alpha(0.0)), (1.0, low)]);
    let shade = container(container(shade).height(32)).align_bottom(Fill);
    let lines = stack![Column::with_children(lines).spacing(8), shade];
    let lines = container(lines).max_height(120.0).clip(true);
    let body = down![8; bold("Lyrics preview", 16.0), lines];
    let style = theme::btn([low; 3], [TEXT; 3], 8.0);
    Some(press(body.width(Fill), 16, style, Message::Nav("lyrics".into())).into())
}

pub fn now_playing(app: &App) -> El<'_> {
    let width = app.right_w() - 32.0;
    let Some(song) = app.current_song() else {
        let open = Message::Nav("search".into());
        let search = press(bold("Search", 14.0), [7, 16], theme::accent(1.0), open);
        let body = down![24; bold("Find something to play", 24.0), search];
        return container(body.align_x(Center)).center(Fill).into();
    };
    let is_station = !song.url.is_empty();
    let title = theme::ulink(&*song.title, width - 40.0, 24.0, Bold, TEXT, album_of(song));
    let lines = down![0; title, artists_line(&song.artists, 16.0, width - 40.0, SUB)];
    let heart = (!is_station).then(|| heart_btn(app, SONG, &song.id, song.starred, 24.0));
    let info = across![0; lines.width(Fill), container(heart).padding(padding::right(-4.0))];
    let name = song.artists.first().map_or(&*song.artist, |a| &*a.name);
    let about = app.lead_artist();
    let about = about.map(|id| about_artist(app, id, name, width));
    let next = app.next_index(true).and_then(|at| {
        let open = more_link("Open queue", Message::Panel(panel::QUEUE));
        let row = queue_row(app, app.queue.song(at)?, Ok(at), width - 32.0);
        Some(panel_card(
            down![12; row![bold("Next in queue", 16.0).width(Fill), open], row],
        ))
    });
    let open_source = if !app.source.page.is_empty() && !app.source.page.starts_with("words:") {
        Message::Nav(app.source.page.clone())
    } else {
        album_of(song)
    };
    let cover = btn(large_cover(app, &song.cover, width, false), album_of(song));
    let body = down![16;
        cover, info.padding(padding::top(2).bottom(8)),
        lyrics_preview(app, song), about,
        (!is_station && !song.artists.is_empty()).then(|| credits(app, song)), next
    ];
    let body = body.padding(Padding::new(16.0).top(0));
    let source = either(app.source.name.is_empty(), &*song.album, &*app.source.name);
    let source = theme::ulink(source, app.right_w() - 64.0, 16.0, Bold, TEXT, open_source);
    down![0; panel_head(source, panel::PLAYING), side_scroll(app, body)].into()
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
        let song = a.queue.song(place).filter(|s| s.id == id);
        let Some(song) = song.cloned() else {
            return iced::Task::none();
        };
        let id = id.clone();
        let remove = task(move |a| {
            let is_same = |&n: &usize| a.queue.song(n).is_some_and(|s| s.id == id);
            let mut places = std::iter::once(place).chain(a.queue.index + 1..a.queue.len());
            let found = places.find(is_same).map(Message::RemoveFromQueue);
            iced::Task::batch(found.map(|remove| a.update(remove)))
        });
        let remove = (place != a.queue.index).then_some(("Remove from queue", remove));
        a.update(open_menu(MenuKind::Song(vec![song], remove)))
    })
}

fn queue_row<'a>(app: &'a App, song: &'a Song, place: Result<usize, usize>, width: f32) -> El<'a> {
    let shift = |n| format!("q{}", n as isize - app.queue.index as isize);
    let (tag, place) = (place.map_or_else(|n| format!("q:{n}"), shift), place.ok());
    let is_playing = || app.current_song().is_some_and(|s| s.id == song.id);
    let current = place.map_or_else(is_playing, |n| n == app.queue.index);
    let again = || Message::Play(vec![song.clone()], 0, "Recently played".into(), 0.0);
    let play = place.map_or_else(again, Message::PlayQueue);
    let play = either(current, Message::Toggle, play);
    let hot = hovered(app, &tag);
    let over = hot.then(|| shade(icon(play_icon(app, current), 20.0), 48.0, 4.0, play.clone()));
    let art = stack![cover(app, &song.cover, 48.0, false), over];
    let remove = place.filter(|_| hot && !current);
    let remove = remove.map(|n| icon_btn(icon::X, 14.0, Message::RemoveFromQueue(n)));
    let title = ell(&*song.title, width - 100.0, 16.0, Medium).color(either(current, ACCENT, TEXT));
    let lines = down![2; title, byline(song, width - 100.0, SUB)];
    let line = across![12; art, lines.width(Fill), remove];
    let movable = place.filter(|&n| n > app.queue.index && app.panel == panel::QUEUE);
    let target = app.queue_drag.filter(|&(_, to)| Some(to) == movable);
    let is_above = target.is_some_and(|(from, to)| to < from);
    let is_below = target.is_some_and(|(from, to)| to > from);
    let mark = |on: bool| on.then(|| theme::block(Fill, 2, ACCENT, 1.0));
    let [above, below] = [is_above, is_below].map(|on| either(on, 6.0, 8.0));
    let line = container(line).padding(Padding::new(8.0).top(above).bottom(below));
    let line = line.style(theme::wash(either(hot, 0.1, 0.0)));
    let line = mouse_area(down![0; mark(is_above), line, mark(is_below)]).on_double_click(play);
    let line = track_hover(line.on_right_press(queue_menu(song, place)), tag.clone());
    let Some(n) = movable else { return line.into() };
    let enter = act(move |a| {
        (a.hover, a.queue_drag) = (Some(tag.clone()), a.queue_drag.map(|(from, _)| (from, n)));
    });
    let drag = act(move |a| a.queue_drag = crate::app::DOWN.load(Relaxed).then_some((n, n)));
    line.on_enter(enter).on_press(drag).into()
}

pub fn device_panel(app: &App) -> El<'_> {
    let settings = &app.cfg.settings;
    let mut others = devices(app);
    let current = others.iter().position(|(id, _)| *id == settings.device);
    let missing = current.is_none() && app.data::<Vec<(String, String)>>("devices").is_some();
    let (id, saved) = (&settings.device, &settings.device_name);
    let saved = either(saved.is_empty(), id, saved);
    let name = current.map_or_else(|| saved.clone(), |n| others.remove(n).1);
    let room = app.right_w() - 2.0 * 8.0 - 24.0 - 12.0;
    let color = either(missing, SUB, ACCENT);
    let name = ell(name, room - 2.0 * 20.0, 16.0, Medium).color(either(missing, TEXT, ACCENT));
    let note = missing.then(|| sub("This device is not available.", 14.0));
    let current = across![12; icon(icon::LAPTOP, 24.0).color(color), down![2; name, note]];
    let current = container(current.padding([0, 20]).height(64).width(Fill));
    let current = current.style(fill(ELEVATED, 8.0));
    let empty = others.is_empty();
    let title = either(empty, "No other devices found", "Select another device");
    let title = container(bold(title, 16.0)).padding(Padding::new(20.0).top(24).bottom(12));
    let rows = others.into_iter().map(|device| {
        let name = ell(device.1.clone(), room - 2.0 * 12.0, 16.0, Medium);
        let line = across![12; icon(icon::DEVICE, 24.0), name].width(Fill);
        press(line, 12, theme::track(), set(use_device, device)).into()
    });
    let rows = Column::with_children(rows).padding([0, 8]);
    let body = down![0; container(current).padding(Padding::from([0, 8]).top(8)), title, rows];
    let head = panel_head(bold("Connect", 16.0), panel::DEVICES);
    down![0; head, side_scroll(app, body.padding(padding::bottom(16)))].into()
}

pub fn add_panel(app: &App) -> El<'_> {
    let head = panel_head(bold("Add to playlist", 16.0), panel::ADD);
    let Some((playlist, songs)) = own_playlist(app) else {
        return head;
    };
    let field = song_finder(app, "pladd", 500.0).size(16);
    let field = container(field.padding(Padding::new(12.0).left(16)));
    let find = finder_text(app);
    let searched = app.data::<Trio>(&format!("search:{find}")).is_some();
    let label = match (find.is_empty(), add_songs(app).next().is_some()) {
        (true, true) => Some("Recently played"),
        (false, false) => searched.then_some("No songs match your search."),
        _ => None,
    };
    let label = label.map(|label| note(label, 14.0, Padding::new(16.0).bottom(8)));
    let width = app.right_w() - 152.0;
    let rows = add_songs(app).map(|song| {
        let is_added = songs.iter().any(|s| s.id == song.id);
        let add = || Message::AddToPlaylist(playlist.id.clone(), vec![song.id.clone()]);
        let glyph = theme::saved(is_added, 16.0).center();
        let add = square(glyph, 32.0, theme::link(SUB), (!is_added).then(add));
        let art = cover(app, &song.cover, 48.0, false);
        let line = across![12; media(art, &song.title, &*song.artist, width, TEXT), add];
        let line = hot_row(app, format!("add:{}", song.id), line.padding(8));
        container(line).padding([0, 8]).into()
    });
    let list = down![0; label, Column::with_children(rows)].padding(padding::bottom(16));
    down![0; head, field.padding([8, 16]), side_scroll(app, list)].into()
}

pub fn queue_panel(app: &App) -> El<'_> {
    let tabs = [("Queue", false), ("Recently played", true)].map(|(label, recent)| {
        let (color, line) = either(app.recent_tab == recent, (TEXT, ACCENT), (SUB, CLEAR));
        let label = bold(label, 14.0).wrapping(text::Wrapping::None);
        let tab = down![6; label, theme::block(Fill, 2, line, 1.0)];
        let show = task(move |a| {
            a.recent_tab = recent;
            a.panel_changed()
        });
        link_btn(tab.padding(padding::top(8)).width(Shrink), color, show).into()
    });
    let tabs = Row::with_children(tabs).spacing(24);
    let head = container(panel_head(tabs, panel::QUEUE)).padding(padding::left(3));
    if !app.recent_tab && app.queue.is_empty() {
        let hint = "Click \"Add to queue\" in the menu of a song to show it here.";
        let glyph = Some(icon(icon::LINES, 32.0).into());
        let title = bold("Add to your queue", 24.0);
        let none = empty_state(glyph, title, sub(hint, 16.0), "Find something to play");
        return down![0; head, container(none).padding([0, 22]).center(Fill)].into();
    }
    let width = app.right_w() - 16.0;
    let list = if app.recent_tab {
        let songs: Vec<_> = recent(app).collect();
        let row = |n: usize| queue_row(app, songs[n], Err(n), width);
        let none = || note("You did not play a track.", 14.0, 8);
        let empty = songs.is_empty() && !app.pages.is_loading("songs:recent");
        down![0; queue_rows(app, 0.0, songs.len(), row), empty.then(none)]
    } else {
        queue_list(app, width)
    };
    let list = list.padding(Padding::new(8.0).top(0));
    down![0; head, stepped(list, SIDE, app.side_at(), QUEUE_ROW)].into()
}

fn side_scroll<'a>(app: &'a App, content: impl Into<El<'a>>) -> Scrollable<'a, Message> {
    stepped(content, SIDE, app.side_at(), f32::INFINITY)
}

fn queue_rows<'a>(app: &App, above: f32, count: usize, row: impl Fn(usize) -> El<'a>) -> El<'a> {
    let height = (app.view_size().1 - 208.0).max(64.0);
    let top = (app.side_at().get() - above).min((count as f32 * QUEUE_ROW - height).max(0.0));
    long_list((top, height), QUEUE_ROW, count, 6, row)
}

fn queue_list(app: &App, width: f32) -> Column<'_, Message> {
    let first = app.queue.index + 1;
    let left = app.queue.len().saturating_sub(first);
    let count = left.min(100);
    let list = queue_rows(app, 154.0, count, |n| {
        let place = first + n;
        let song = app.queue.song(place).expect("a song in view");
        queue_row(app, song, Ok(place), width)
    });
    let above = Padding::new(8.0).top(16);
    let current = app.current_song().map(|song| {
        let title = ell("Now playing", width - 16.0, 16.0, Bold);
        down![0; container(title).padding(above), queue_row(app, song, Ok(app.queue.index), width)]
    });
    let next = (count > 0).then(|| {
        let from = format!("Next from: {}", app.source.name);
        let title = either(app.source.name.is_empty(), "Next in queue".into(), from);
        let title = ell(title, width - 116.0, 16.0, Bold).width(Fill);
        across![0; title, more_link("Clear queue", task(App::clear_queue))].padding(above)
    });
    let more = || note(plural((left - count) as u32, "more song"), 14.0, 8);
    down![0; current, next, list, (left > count).then(more)]
}
