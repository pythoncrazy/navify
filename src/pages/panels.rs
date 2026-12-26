use super::*;
use iced::widget::Scrollable;
use std::collections::HashSet;
use std::sync::atomic::Ordering::Relaxed;

const QUEUE_ROW: f32 = 64.0;

fn panel_head<'a>(title: impl Into<El<'a>>, extra: Option<El<'a>>, panel: u8) -> El<'a> {
    let close = tool_btn(icon(icon::X, 20.0), Message::Panel(panel));
    let head = across![8; container(title).width(Fill), extra, close];
    head.height(64).padding([0, 16]).into()
}

fn own_source(app: &App) -> Option<&str> {
    let page = app.source.page.as_str();
    (!page.is_empty() && !page.starts_with("words:")).then_some(page)
}

fn elevated_card<'a>(content: impl Into<El<'a>>) -> Container<'a, Message> {
    container(content).width(Fill).style(fill(ELEVATED, 8.0))
}

pub fn now_playing(app: &App) -> El<'_> {
    let width = app.right_w() - 32.0;
    let Some(song) = app.current_song() else {
        let open = Message::Nav("search".into());
        let search = press(bold("Search", 14.0), [7, 16], theme::accent(1.0), open);
        let body = down![24; bold("Find something to play", 24.0), search];
        let head = panel_head(bold("Now playing", 16.0), None, panel::PLAYING);
        return down![0; head, centered_state(body, 0, true)].into();
    };
    let is_station = !song.url.is_empty();
    let menu =
        (!is_station).then(|| with(App::open_menu, MenuKind::Song(vec![song.clone()], None)));
    let right = menu.clone().unwrap_or(Message::Noop);
    let title = theme::ulink(&*song.title, width - 40.0, 24.0, Bold, TEXT, album_of(song));
    let title = mouse_area(title).on_right_press(right.clone());
    let lines = down![0; title, artists_line(&song.artists, 16.0, width - 40.0, SUB)];
    let heart = (!is_station).then(|| star_btn(app, SONG, &song.id, song.starred, 24.0));
    let info = across![0; lines.width(Fill), container(heart).padding(padding::right(-4.0))];
    let lyrics = lyric_place(app, song).map(|(lyrics, line, synced, ..)| {
        let now = line.filter(|_| synced).map(|n| lyrics.lines[n].0);
        let lines = lyrics.lines[line.unwrap_or(0)..].iter();
        let lines = lines.filter(|(_, t)| !t.is_empty()).take(3);
        let color = head_color(app, &song.cover);
        let (pale, low) = (theme::pale(color), theme::deep(color));
        let lines = lines.map(|(time, l)| {
            let line = bold(l, 24.0).wrapping(text::Wrapping::WordOrGlyph);
            line.color(either(now == Some(*time), TEXT, pale)).into()
        });
        let stops = [(0.0, low.scale_alpha(0.0)), (1.0, low)];
        let shade = back(&stops, None, Space::new().width(Fill).height(40));
        let shade = container(shade).align_bottom(Fill);
        let lines = stack![Column::with_children(lines).spacing(8), shade];
        let lines = container(lines).max_height(124.0).clip(true);
        let body = down![16; bold("Lyrics preview", 16.0), lines].width(Fill);
        let style = theme::btn([low; 3], [TEXT; 3], 8.0);
        let pad = Padding::new(16.0).top(20.0);
        press(body, pad, style, Message::Nav("lyrics".into()))
    });
    let lead = song.artists.first();
    let name = lead.map_or(&*song.artist, |a| &*a.name);
    let about = app.lead_artist().map(|id| {
        let head = container(bold("About the artist", 16.0)).padding(16);
        let face = app.artist_cover(id);
        let photo = app.image(&format!("w:{face}"), app.bucket(width));
        let around = Padding::new(16.0).top(either(photo.is_some(), 16.0, 0.0));
        let (top, face): (El, _) = if let Some(handle) = photo {
            let photo =
                wide_photo(handle, width * 0.6, border::top(8)).content_fit(ContentFit::Cover);
            let shade = fill(theme::gradient(PI, BG.scale_alpha(0.5), CLEAR), 0.0);
            (stack![photo, head.width(Fill).style(shade)].into(), None)
        } else {
            let face = container(cover(app, face, 80.0, true)).padding(padding::bottom(8));
            (head.into(), Some(face))
        };
        let artist = app.find_artist(id);
        let counts =
            artist.map(|a| Column::with_children(artist_counts(a).map(|c| sub(c, 16.0).into())));
        let follow = star_btn(app, ARTIST, id, artist.is_some_and(|a| a.starred), 0.0);
        let counts = across![0; down![0; counts].width(Fill), follow];
        let info = app.data::<Info>(&format!("info:{id}"));
        let bio = info.map(|i| plain(&i.biography)).filter(|b| !b.is_empty());
        let bio = bio.map(|b| {
            let lines = sub(b, 14.0)
                .line_height(1.4)
                .wrapping(text::Wrapping::WordOrGlyph);
            container(lines).max_height(62.0).clip(true)
        });
        let name = bold(name, 16.0).wrapping(text::Wrapping::WordOrGlyph);
        let body = down![8; face, btn(name, go("artist", id)), counts, bio].width(Fill);
        let card = elevated_card(down![0; top, body.padding(around)]);
        btn(card, with(App::open_modal, (id.into(), modal::ARTIST)))
    });
    let credits = (!is_station && !song.artists.is_empty()).then(|| {
        let show = with(App::open_modal, (song.id.clone(), modal::SONG));
        let all = more_link("Show all", show);
        let main = lead.map(|a| &a.id);
        let rows = song.artists.iter().take(5).map(|a| {
            let role = either(Some(&a.id) == main, "Main Artist", "Featured Artist");
            let name = txt(&*a.name, 16.0).wrapping(text::Wrapping::WordOrGlyph);
            let follow = (!a.id.is_empty()).then(|| {
                let on = app.find_artist(&a.id).is_some_and(|x| x.starred);
                star_btn(app, ARTIST, &a.id, on, 0.0)
            });
            across![8; down![0; btn(name, go("artist", &a.id)), sub(role, 14.0)].width(Fill), follow].into()
        });
        let head = across![0; bold("Credits", 16.0).width(Fill), all];
        elevated_card(down![0; head].extend(rows).spacing(16).padding(16))
    });
    let next = app.next_index(true).and_then(|at| {
        let open = more_link("Open queue", Message::Panel(panel::QUEUE));
        let row = queue_row(app, app.queue.song(at)?, Ok(at), width - 32.0);
        let card = down![12; row![bold("Next in queue", 16.0).width(Fill), open], row];
        Some(elevated_card(card.padding(16)))
    });
    let open_source = own_source(app).map_or_else(|| album_of(song), |p| Message::Nav(p.into()));
    let art = cover_r(app, &song.cover, LARGE, width, 8.0);
    let cover = mouse_area(btn(art, album_of(song))).on_right_press(right);
    let body =
        down![16; cover, info.padding(padding::top(2).bottom(8)), lyrics, about, credits, next];
    let more = menu.map(|open| {
        let open = menu_below(open, 4.0, 8.0);
        let dots = focus_btn(tool_btn(icon(icon::DOTS, 20.0), None), open, 16.0, false);
        tip(
            dots,
            "More options",
            iced::widget::tooltip::Position::Bottom,
        )
    });
    let source = either(app.source.name.is_empty(), &*song.album, &*app.source.name);
    let room = (app.right_w() - either(is_station, 72.0, 112.0)).max(0.0);
    let source = theme::ulink(source, room, 16.0, Bold, TEXT, open_source);
    let head = panel_head(source, more, panel::PLAYING);
    down![0; head, side_scroll(app, body.padding(Padding::new(16.0).top(0)))].into()
}

pub fn recent(app: &App) -> impl Iterator<Item = &Song> {
    let server = app.data::<SongsPage>("songs:recent");
    let server = server.into_iter().flat_map(|(s, _)| s);
    let server = server.filter(|s| !app.recent.iter().any(|r| r.id == s.id));
    app.recent.iter().chain(server).take(50)
}

fn queue_row<'a>(app: &'a App, song: &'a Song, place: Result<usize, usize>, width: f32) -> El<'a> {
    let shift = |n| format!("q{}", n as isize - app.queue.index as isize);
    let (tag, place) = (place.map_or_else(|n| format!("q:{n}"), shift), place.ok());
    let is_playing = || app.current_song().is_some_and(|s| s.id == song.id);
    let current = place.map_or_else(is_playing, |n| n == app.queue.index);
    let again = || Message::Play(vec![song.clone()], 0, "Recently played".into(), 0.0);
    let play = place.map_or_else(again, |n| with(App::play_queue, n));
    let (play, hot) = (either(current, Message::Toggle, play), hovered(app, &tag));
    let over = hot.then(|| (current && app.playing, play.clone()));
    let art = cover_play(cover(app, &song.cover, 48.0, false), 48.0, false, over);
    let remove = place.filter(|_| hot && !current);
    let remove = remove.map(|n| icon_btn(icon::X, 14.0, with(App::remove_from_queue, n)));
    let title = ell(&*song.title, width - 100.0, 16.0, Medium).color(either(current, ACCENT, TEXT));
    let line =
        across![12; art, down![2; title, byline(song, width - 100.0, SUB)].width(Fill), remove];
    let movable = place.filter(|&n| n > app.queue.index && app.panel == panel::QUEUE);
    let drag = app.queue_drag.filter(|&(_, to)| Some(to) == movable);
    let (above, below) = drag.map_or((false, false), |(f, t)| (t < f, t > f));
    let mark = |on: bool| on.then(|| theme::block(Fill, 2, ACCENT, 1.0));
    let [top, bot] = [above, below].map(|on| either(on, 6.0, 8.0));
    let line = line.padding(Padding::new(8.0).top(top).bottom(bot));
    let row = down![0; mark(above), line, mark(below)];
    let menu = if !song.url.is_empty() && (place.is_none() || current) {
        Message::Noop
    } else if let Some(place) = place {
        let id = song.id.clone();
        task(move |a| {
            let song = a.queue.song(place).filter(|s| s.id == id).cloned()?;
            let id = id.clone();
            let remove = task(move |a| {
                let mut at = std::iter::once(place).chain(a.queue.index + 1..a.queue.len());
                a.remove_from_queue(at.find(|&n| a.queue.song(n).is_some_and(|s| s.id == id))?)
            });
            let drop = (place != a.queue.index).then_some(("Remove from queue", remove));
            (song.url.is_empty() || drop.is_some()).then_some(())?;
            a.open_menu(MenuKind::Song(vec![song], drop))
        })
    } else {
        with(App::open_menu, MenuKind::Song(vec![song.clone()], None))
    };
    let line = hot_row(tag.clone(), either(hot, 0.1, 0.0), row);
    let line = line.on_double_click(play).on_right_press(menu);
    let Some(n) = movable else { return line.into() };
    let enter = act(move |a| {
        (a.hover, a.queue_drag) = (Some(tag.clone()), a.queue_drag.map(|(from, _)| (from, n)));
    });
    let drag = act(move |a| a.queue_drag = crate::app::DOWN.load(Relaxed).then_some((n, n)));
    line.on_enter(enter).on_press(drag).into()
}

pub fn device_panel(app: &App) -> El<'_> {
    let s = &app.cfg.settings;
    let mut others = devices(app);
    let current = others.iter().position(|(id, _)| *id == s.device);
    let missing = current.is_none() && app.data::<Vec<(String, String)>>("devices").is_some();
    let saved = either(s.device_name.is_empty(), &s.device, &s.device_name);
    let name = current.map_or_else(|| saved.clone(), |n| others.remove(n).1);
    let (room, color) = (app.right_w() - 52.0, either(missing, SUB, ACCENT));
    let name = ell(name, room - 40.0, 16.0, Medium).color(either(missing, TEXT, ACCENT));
    let note = missing.then(|| sub("This device is not available.", 14.0));
    let current = across![12; icon(icon::LAPTOP, 24.0).color(color), down![2; name, note]];
    let current = elevated_card(current.padding([0, 20]).height(64));
    let empty = others.is_empty();
    let title = either(empty, "No other devices found", "Select another device");
    let title = container(bold(title, 16.0)).padding(Padding::new(20.0).top(24).bottom(12));
    let pick: fn(&mut Settings, _) = |s, (id, n)| (s.device, s.device_name) = (id, n);
    let rows = others.into_iter().map(|d| {
        let line =
            across![12; icon(icon::DEVICE, 24.0), ell(d.1.clone(), room - 24.0, 16.0, Medium)];
        press(line.width(Fill), 12, theme::track(), set(pick, d)).into()
    });
    let rows = Column::with_children(rows).padding([0, 8]);
    let body = down![0; container(current).padding(Padding::from([0, 8]).top(8)), title, rows];
    let head = panel_head(bold("Connect", 16.0), None, panel::DEVICES);
    down![0; head, side_scroll(app, body.padding(padding::bottom(16)))].into()
}

pub fn add_panel(app: &App) -> El<'_> {
    let head = panel_head(bold("Add to playlist", 16.0), None, panel::ADD);
    let Some((playlist, songs)) = own_playlist(app) else {
        return head;
    };
    let field = song_finder(app, "pladd", 500.0).size(16);
    let field = container(field.padding(Padding::new(12.0).left(16)));
    let find = app.search.songs.as_deref().unwrap_or("").trim();
    let picks: Vec<_> = add_songs(app).collect();
    let searched = app.data::<Trio>(&format!("search:{find}")).is_some();
    let label = match (find.is_empty(), !picks.is_empty()) {
        (true, true) => Some("Recently played"),
        (false, false) => searched.then_some("No songs match your search."),
        _ => None,
    };
    let label = label.map(|l| note(l, 14.0, Padding::new(16.0).bottom(8)));
    let mut unseen: HashSet<&str> = picks.iter().map(|&s| &*s.id).collect();
    songs.iter().for_each(|s| _ = unseen.remove(&*s.id));
    let width = app.right_w() - 152.0;
    let rows = picks.into_iter().map(|song| {
        let is_added = !unseen.contains(&*song.id);
        let add = || Message::AddToPlaylist(playlist.id.clone(), vec![song.id.clone()]);
        let add = tool_btn(theme::saved(is_added, 16.0), (!is_added).then(add));
        let row = add_song_row(app, song, width, false, add.into());
        container(row).padding([0, 8]).into()
    });
    let list = down![0; label, Column::with_children(rows)].padding(padding::bottom(16));
    down![0; head, field.padding([8, 16]), side_scroll(app, list)].into()
}

pub fn queue_panel<'a>(app: &'a App) -> El<'a> {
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
    let head = panel_head(Row::with_children(tabs).spacing(24), None, panel::QUEUE);
    if !app.recent_tab && app.queue.is_empty() {
        let hint = "Click \"Add to queue\" in the menu of a song to show it here.";
        let (title, hint) = (bold("Add to your queue", 24.0), sub(hint, 16.0));
        let none = empty_state(Some(icon::LINES), title, hint, "Find something to play");
        return down![0; head, none].into();
    }
    let (width, height) = (app.right_w() - 16.0, (app.view_size().1 - 208.0).max(64.0));
    let rows = |above: f32, count: usize, row: &dyn Fn(usize) -> El<'a>| {
        let top = (app.side_at().get() - above).min((count as f32 * QUEUE_ROW - height).max(0.0));
        long_list((top, height), QUEUE_ROW, count, 3, false, row)
    };
    let list = if app.recent_tab {
        let songs: Vec<_> = recent(app).collect();
        if songs.is_empty() && !app.pages.is_loading("songs:recent") {
            let title = bold("You did not play a track.", 24.0).align_x(Center);
            let hint = sub("Tracks that you play show here.", 16.0);
            let none = empty_state(Some(icon::CLOCK), title, hint, "Find something to play");
            return down![0; head, none].into();
        }
        down![0; rows(0.0, songs.len(), &|n| queue_row(app, songs[n], Err(n), width))]
    } else {
        let first = app.queue.index + 1;
        let left = app.queue.len().saturating_sub(first);
        let count = left.min(100);
        let list = rows(154.0, count, &|n| {
            let song = app.queue.song(first + n).expect("a song in view");
            queue_row(app, song, Ok(first + n), width)
        });
        let above = Padding::new(8.0).top(16);
        let current = app.current_song().map(|song| {
            let title = ell("Now playing", width - 16.0, 16.0, Bold);
            down![0; container(title).padding(above), queue_row(app, song, Ok(app.queue.index), width)]
        });
        let next = (count > 0).then(|| {
            let room = width - 116.0;
            let page = own_source(app).filter(|_| !app.source.name.is_empty());
            let title: El = if let Some(page) = page {
                let prefix = "Next from: ";
                let max = (room - theme::width(prefix, 16.0, Bold)).max(0.0);
                let open = Message::Nav(page.into());
                let name = theme::ulink(&*app.source.name, max, 16.0, Bold, TEXT, open);
                across![0; bold(prefix, 16.0), name].width(Fill).into()
            } else {
                let from = format!("Next from: {}", app.source.name);
                let title = either(app.source.name.is_empty(), "Next in queue".into(), from);
                ell(title, room, 16.0, Bold).width(Fill).into()
            };
            across![0; title, more_link("Clear queue", task(App::clear_upcoming))].padding(above)
        });
        let more = || note(plural((left - count) as u32, "more song"), 14.0, 8);
        down![0; current, next, list, (left > count).then(more)]
    };
    down![0; head, stepped(list.padding(Padding::new(8.0).top(0)), SIDE, app.side_at(), QUEUE_ROW)]
        .into()
}

fn side_scroll<'a>(app: &'a App, content: impl Into<El<'a>>) -> Scrollable<'a, Message> {
    stepped(content, SIDE, app.side_at(), f32::INFINITY)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sim<'a>(size: (f32, f32), view: El<'a>) -> iced_test::Simulator<'a, Message> {
        let settings = iced::Settings {
            fonts: theme::FONTS.map(Into::into).into(),
            default_font: theme::figtree(Normal),
            ..Default::default()
        };
        iced_test::Simulator::with_size(settings, size, view)
    }

    fn right_click(ui: &mut iced_test::Simulator<'_, Message>, at: iced::Point) {
        use iced::mouse::{Button::Right, Event::*};
        ui.point_at(at);
        ui.simulate([
            iced::Event::Mouse(CursorMoved { position: at }),
            iced::Event::Mouse(ButtonPressed(Right)),
            iced::Event::Mouse(ButtonReleased(Right)),
        ]);
    }

    fn item(id: &str, url: &str) -> Song {
        Song {
            id: id.into(),
            title: id.into(),
            album: "Alb".into(),
            url: url.into(),
            duration: 60.0,
            ..Default::default()
        }
    }

    #[test]
    fn now_playing_menu_opens_for_songs_only() {
        let mut a = App::default();
        a.panel = panel::PLAYING;
        a.queue = vec![item("SongA", "")].into();
        let mut ui = sim((a.right_w(), 700.0), now_playing(&a));
        let dots = ui
            .find(icon::DOTS.to_string())
            .expect("header dots")
            .bounds();
        let _ = ui.click(icon::DOTS.to_string()).expect("click dots");
        for m in ui.into_messages() {
            let _ = a.update(m);
        }
        assert!(matches!(
            a.menu.as_ref().map(|m| &m.kind),
            Some(MenuKind::Song(s, None)) if &*s[0].id == "SongA"
        ));
        assert!(dots.y < 64.0);

        a.menu = None;
        let mut ui = sim((a.right_w(), 700.0), now_playing(&a));
        let title = ui.find("SongA").expect("title").bounds();
        right_click(&mut ui, title.center());
        for m in ui.into_messages() {
            let _ = a.update(m);
        }
        assert!(matches!(
            a.menu.as_ref().map(|m| &m.kind),
            Some(MenuKind::Song(s, None)) if &*s[0].id == "SongA"
        ));

        a.menu = None;
        let mut ui = sim((a.right_w(), 700.0), now_playing(&a));
        right_click(&mut ui, iced::Point::new(a.right_w() / 2.0, 120.0));
        for m in ui.into_messages() {
            let _ = a.update(m);
        }
        assert!(matches!(
            a.menu.as_ref().map(|m| &m.kind),
            Some(MenuKind::Song(s, None)) if &*s[0].id == "SongA"
        ));

        a.menu = None;
        a.queue = vec![item("LiveFM", "http://stream")].into();
        let mut ui = sim((a.right_w(), 700.0), now_playing(&a));
        assert!(ui.find(icon::DOTS.to_string()).is_err());
        let title = ui.find("LiveFM").expect("station title").bounds();
        right_click(&mut ui, title.center());
        for m in ui.into_messages() {
            let _ = a.update(m);
        }
        assert!(a.menu.is_none());
    }

    #[test]
    fn queue_panel_clear_upcoming_radio_menu_and_recent_empty_state() {
        let mut a = App::default();
        a.panel = panel::QUEUE;
        a.playing = true;
        a.queue = vec![
            item("Radio1", "http://stream1"),
            item("Radio2", "http://stream2"),
        ]
        .into();

        let mut ui = sim((a.right_w(), 700.0), queue_panel(&a));
        let current = ui.find("Radio1").expect("current radio").bounds();
        right_click(&mut ui, current.center());
        for m in ui.into_messages() {
            let _ = a.update(m);
        }
        assert!(a.menu.is_none());

        let mut ui = sim((a.right_w(), 700.0), queue_panel(&a));
        let upcoming = ui.find("Radio2").expect("upcoming radio").bounds();
        right_click(&mut ui, upcoming.center());
        for m in ui.into_messages() {
            let _ = a.update(m);
        }
        assert!(matches!(
            a.menu.as_ref().map(|m| &m.kind),
            Some(MenuKind::Song(s, Some(("Remove from queue", _)))) if &*s[0].id == "Radio2"
        ));

        a.menu = None;
        let mut ui = sim((a.right_w(), 700.0), queue_panel(&a));
        let _ = ui.click("Clear queue").expect("clear queue");
        for m in ui.into_messages() {
            let _ = a.update(m);
        }
        assert_eq!(a.queue.len(), 1);
        assert_eq!(a.current_song().map(|s| &*s.id), Some("Radio1"));
        assert!(a.playing);

        a.recent_tab = true;
        let mut ui = sim((a.right_w(), 700.0), queue_panel(&a));
        let title = ui
            .find("You did not play a track.")
            .expect("empty title")
            .bounds();
        assert!(ui.find("Find something to play").is_ok());
        assert!(title.y > 150.0, "expected centered empty state: {title:?}");
    }
}
