use super::*;

const ROW: f32 = 40.0;
const MAIN: u8 = 0;
const PLAYLISTS: u8 = 1;
const RATE: u8 = 2;
const SLEEP: u8 = 3;

type MenuPanel<'a> = (El<'a>, Size);
type Change = fn(&mut Settings, bool);
type Entry = Option<(Option<char>, Cow<'static, str>, Message, u8)>;

fn panel<'a>(content: impl Into<El<'a>>, radius: f32, w: f32, h: f32) -> MenuPanel<'a> {
    let c = container(content).padding(4).width(w).height(h);
    let c = c.style(fill(theme::MENU, radius));
    let body = either(
        w > 0.0 && h > 0.0,
        wrap(c, Mode::Shadow(radius)),
        Space::new().into(),
    );
    (body, Size::new(w, h))
}

fn entry<'a>(content: Row<'a, Message>, msg: Message, h: f32) -> El<'a> {
    let bg = [CLEAR, theme::MENU_HOVER, theme::MENU_HOVER];
    let style = theme::btn(bg, [tint(0.9); 3], 2.0);
    let row = press(content.height(h).width(Fill), [0, 12], style, None);
    focus_btn(row, msg, 2.0, true)
}

fn choice<'a>(l: &'a str, g: Option<char>, on: bool, mark: char, m: Message) -> El<'a> {
    let c = either(on, ACCENT, tint(0.9));
    let glyph = g.map(|g| icon(g, 16.0).color(either(on, ACCENT, SUB)));
    let text = txt(l, 14.0).color(c).width(Fill);
    let end: Option<El<'a>> = if mark != '\0' {
        on.then(|| icon(mark, 16.0).color(c).into())
    } else {
        let edge = border::rounded(2).width(f32::from(!on)).color(SUB);
        let bg = either(on, ACCENT, CLEAR);
        let style = container::Style::default().background(bg).border(edge);
        let box_ = container(on.then(|| icon(icon::CHECK, 12.0).color(BG))).center(16);
        Some(box_.style(move |_| style).into())
    };
    let h = either(mark == '\0', 48.0, ROW);
    entry(across![12; glyph, text, end], m, h)
}

fn choices<'a, const N: usize>(g: [(&'a str, Vec<El<'a>>); N], w: f32, r: f32) -> MenuPanel<'a> {
    let (mut col, mut h, mut first) = (Column::new(), 8.0, true);
    for (label, rows) in g.into_iter().filter(|(_, rows)| !rows.is_empty()) {
        if w > 160.0 && !first {
            let sep = container(rule()).padding(padding::top(2).bottom(3));
            (col, h) = (col.push(sep), h + 6.0);
        }
        let head = (!label.is_empty()).then(|| {
            let t = bold(label, 12.0).color(tint(0.7));
            container(t).padding(Padding::new(12.0).top(13)).height(42)
        });
        h += rows.len() as f32 * r + either(head.is_some(), 42.0, 0.0);
        (col, first) = (col.push(head).extend(rows), false);
    }
    panel(col, 4.0, w, h)
}

fn item(icon: impl Into<Option<char>>, label: impl Into<Cow<'static, str>>, m: Message) -> Entry {
    Some((icon.into(), label.into(), m, MAIN))
}

fn submenu(glyph: char, label: &'static str, submenu: u8) -> Entry {
    Some((Some(glyph), label.into(), Message::Noop, submenu))
}

fn selected(f: impl Fn(&mut App, Vec<Song>, Message) -> Effect + Send + Sync + 'static) -> Message {
    task(move |a| {
        let is_song = |m: &mut Menu| matches!(m.kind, MenuKind::Song(..));
        let MenuKind::Song(songs, remove) = a.menu.take_if(is_song)?.kind else {
            return None;
        };
        f(a, songs, remove.map_or(Message::Noop, |(_, r)| r))
    })
}

pub fn menu<'a>(app: &'a App, menu: &'a Menu, level: u8, room: f32) -> MenuPanel<'a> {
    let s = &app.cfg.settings;
    let new_pl = || task(|a| a.create_playlist(String::new(), Vec::new()));
    match &menu.kind {
        MenuKind::Create => {
            let glyph = container(icon(icon::MUSIC, 24.0)).center(48);
            let label = down![2; bold("Playlist", 16.0), sub("Create a playlist with songs", 14.0)];
            let content = across![12; glyph.style(fill(tint(0.1), 24.0)), label];
            let style = theme::btn([0.0, 0.1, 0.1].map(tint), [TEXT; 3], 6.0);
            let row = press(content.width(Fill), 8, style, None);
            return panel(focus_btn(row, new_pl(), 6.0, true), 8.0, 367.0, 72.0);
        }
        MenuKind::View => {
            let list = ("List", icon::LIST, false);
            let (g, c) = (("Grid", icon::GRID, true), ("Compact", icon::COMPACT, true));
            let of_grid: (_, _, Change) = ([list, g], s.disc_grid, |s, v| s.disc_grid = v);
            let of_rows: (_, _, Change) = ([c, list], s.compact, |s, v| s.compact = v);
            let (sorts, (views, saved, change)) = match route_kind(app) {
                "discography" => {
                    let arrow = either(app.artist.reversed, icon::ARROW_UP, icon::ARROW_DOWN);
                    let opt = |(l, by)| {
                        let on = app.artist.by_name == by;
                        let pick = task(move |a| {
                            let rev = on && !a.artist.reversed;
                            (a.menu, a.artist.reversed, a.artist.by_name) = (None, rev, by);
                            a.load_near()
                        });
                        choice(l, None, on, arrow, pick)
                    };
                    let sorts = [("Release date", false), ("Name", true)].map(opt);
                    (sorts.into(), of_grid)
                }
                "playlist" => {
                    let saved = app.playlist_sort;
                    let arrow = either(saved & SORT_DOWN != 0, icon::ARROW_DOWN, icon::ARROW_UP);
                    let opt = |(&l, sort)| {
                        let on = sort == saved & SORT_KEY;
                        let base = sort | either(sort == 4, SORT_DOWN, 0);
                        let next = either(sort == 0, 0, either(on, saved ^ SORT_DOWN, base));
                        let pick = act(move |a| (a.menu, a.playlist_sort) = (None, next));
                        choice(l, None, on, either(sort == 0, icon::CHECK, arrow), pick)
                    };
                    (ORDER.iter().zip(0..).map(opt).collect(), of_rows)
                }
                _ => (Vec::new(), of_rows),
            };
            let vopt = |(l, g, v)| choice(l, Some(g), v == saved, icon::CHECK, set(change, v));
            let groups = [("Sort by", sorts), ("View as", views.map(vopt).into())];
            return choices(groups, 160.0, ROW);
        }
        MenuKind::LibSort => {
            let sopt = |(&l, n)| {
                let pick = set(|s, v| s.lib_sort = v, n);
                choice(l, None, n == s.lib_sort, icon::CHECK, pick)
            };
            let vopt = |(&g, v)| {
                let on = s.lib_view == v;
                let c = either(on, ACCENT, SUB);
                let style = theme::btn([either(on, 0.1, 0.0), 0.1, 0.1].map(tint), [c; 3], 4.0);
                let btn = square(icon(g, 16.0).color(c).center(), 32.0, style, None);
                focus_btn(btn.width(48), set(|s, v| s.lib_view = v, v), 4.0, true)
            };
            let sorts = LIB_SORTS.iter().zip(0..).map(sopt).collect();
            let views = Row::with_children(LIB_VIEWS.iter().zip(0..).map(vopt)).padding(4);
            let views = container(views).style(fill(ELEVATED, 4.0)).into();
            return choices([("Sort by", sorts), ("View as", vec![views])], 208.0, ROW);
        }
        MenuKind::Disc => {
            let Some(Discography(id, group, _, albums)) = Discography::of(app) else {
                return panel(Space::new(), 4.0, 0.0, 0.0);
            };
            let opt = |&(g, l): &(&str, &'static str)| {
                let label = either(g == "all", "All", l);
                let open = go("discography", &format!("{id}:{g}"));
                choice(label, None, g == group, icon::CHECK, open)
            };
            let rows = GROUPS.iter().filter(|(g, _)| has_group(albums, g));
            return choices([("", rows.map(opt).collect())], 160.0, ROW);
        }
        MenuKind::Columns => {
            let is_al = in_album(app);
            let dates = matches!(route_kind(app), "playlist" | "liked" | "songs");
            let col = |show: bool, label, on, f: fn(&mut Settings) -> &mut bool| {
                let toggle = set(|s, f: fn(&mut Settings) -> &mut bool| *f(s) ^= true, f);
                show.then(|| choice(label, None, on, '\0', toggle))
            };
            let rows = [
                col(!is_al, "Album", !s.hide_album, |s| &mut s.hide_album),
                col(dates, "Date added", !s.hide_added, |s| &mut s.hide_added),
                col(is_al, "Plays", !s.hide_plays, |s| &mut s.hide_plays),
                col(true, "Rating", s.ratings, |s| &mut s.ratings),
                col(!is_al, "Plays", s.plays, |s| &mut s.plays),
                col(true, "Duration", !s.hide_duration, |s| &mut s.hide_duration),
            ];
            let rows = rows.into_iter().flatten().collect();
            return choices([("Columns", rows)], 160.0, 48.0);
        }
        MenuKind::Song(s, _) if level == RATE && s.len() == 1 => {
            return panel(stars(app, &s[0], SUB, true).padding(2), 4.0, 192.0, 48.0);
        }
        _ => {}
    }
    let ids: fn(Vec<Song>) -> Vec<Id> = |s| s.into_iter().map(|s| s.id).collect();
    let mut items = Vec::new();
    if level == PLAYLISTS {
        let (route, skip) = match &menu.kind {
            MenuKind::Album(a) => (Some(format!("album:{}", a.id)), ""),
            MenuKind::Playlist(p) => (Some(format!("playlist:{}", p.id)), &*p.id),
            _ => (None, ""),
        };
        let add = |pl: Id| match route.clone() {
            Some(r) => with(App::add_page, (r, pl)),
            None => selected(move |a, songs, _| match &songs[..] {
                _ if !pl.is_empty() => a.handle(Message::AddToPlaylist(pl.clone(), ids(songs))),
                [song] => a.create_playlist(song.title.to_string(), ids(songs)),
                _ => a.create_playlist(String::new(), ids(songs)),
            }),
        };
        let mut pls = matching_playlists(app, &menu.find);
        pls.retain(|(_, p)| app.edits(p) && &*p.id != skip);
        items.push(item(icon::PLUS, "New playlist", add(Id::from(""))));
        items.extend((!pls.is_empty()).then_some(None));
        let row = |(_, p): (usize, &Playlist)| item(None, p.name.to_string(), add(p.id.clone()));
        items.extend(pls.into_iter().map(row));
    } else if level == SLEEP && matches!(menu.kind, MenuKind::Song(..)) {
        let after = |secs| with(App::sleep, secs);
        let mins = [5, 10, 15, 30, 45].map(|n| (Cow::Owned(format!("{n} minutes")), n * 60));
        let more = [(Cow::from("1 hour"), 3600), (Cow::from("End of track"), 0)];
        for (l, secs) in mins.into_iter().chain(more) {
            let on = app.sleep.is_some_and(|x| x.0 == secs);
            items.push(item(on.then_some(icon::CHECK), l, after(Some(secs))));
        }
        if let Some((_, end)) = app.sleep {
            let label: Cow<'static, str> = end.map_or("Turn off timer".into(), |end| {
                let left = end.saturating_duration_since(std::time::Instant::now());
                format!("Turn off timer ({} min left)", left.as_secs().div_ceil(60)).into()
            });
            items.extend([None, item(None, label, after(None))]);
        }
    } else {
        let star = |k, id: &Id, on, states: [(char, &'static str); 2]| {
            let on = app.star_state(k, id).unwrap_or(on);
            let (g, l) = states[usize::from(on)];
            let a = (k, id.clone(), !on);
            item(g, l, with(|a, (k, i, v)| a.set_starred(k, vec![i], v), a))
        };
        let qpage = |k, id| {
            let msg = Message::PlayFrom(format!("{k}:{id}"), 2, None);
            item(icon::LISTPLUS, "Add to queue", msg)
        };
        let radio = |k, id| {
            let msg = Message::PlayFrom(format!("similar:{id}"), 4, None);
            item(icon::RADIO, format!("Go to {k} radio"), msg)
        };
        let goto = |k, g, id: &str| {
            let away = !id.is_empty() && app.route != format!("{k}:{id}");
            away.then(|| item(g, format!("Go to {k}"), go(k, id)))
        };
        let pin = |kind, id: &str| {
            let route = format!("{kind}:{id}");
            let flip = |s: &mut Settings, r: String| match s.pins.contains(&r) {
                true => s.pins.retain(|p| *p != r),
                false => s.pins.push(r),
            };
            let verb = either(s.pins.contains(&route), "Unpin", "Pin");
            item(icon::PIN, format!("{verb} {kind}"), set(flip, route))
        };
        match &menu.kind {
            MenuKind::User => {
                items.push(item(icon::EXTERNAL, "Account", task(App::open_account)));
                let nav = pairs! { "Profile" => "profile", "Recents" => "albums:recent", "Settings" => "settings" };
                items.extend(nav.map(|(l, r)| item(None, l, Message::Nav(r.into()))));
                let servers = app.cfg.servers.iter();
                for s in servers.filter(|s| app.cfg.active.as_ref() != Some(&s.id)) {
                    let l = format!("Switch to {} on {}", s.user, s.name);
                    items.push(item(None, l, with(App::use_server, s.id.clone())));
                }
                items.push(item(None, "Log out", Message::LogOut));
            }
            MenuKind::Song(songs, remove) => {
                let liked = |s: &Song| app.star_state(SONG, &s.id).unwrap_or(s.starred);
                let on = songs.iter().all(liked);
                let (label, glyph) = match (on, app.route == "liked") {
                    (false, _) => ("Add to Liked Songs", theme::fill::HEART),
                    (_, true) => ("Remove from Liked Songs", theme::fill::HEART),
                    _ => ("Remove from your Liked Songs", icon::SAVED),
                };
                let like = selected(move |a, songs, _| a.set_starred(SONG, ids(songs), !on));
                let q = |next| selected(move |a, s, _| a.add_to_queue(s, next));
                items.push(submenu(icon::PLUS, "Add to playlist", PLAYLISTS));
                let drop = remove.as_ref();
                items.extend(drop.map(|r| item(icon::MINUS, r.0, selected(|a, _, r| a.handle(r)))));
                items.extend([
                    item(glyph, label, like),
                    item(icon::LISTPLUS, "Add to queue", q(false)),
                    item(icon::QUEUE, "Play next", q(true)),
                    submenu(icon::CLOCK, "Sleep timer", SLEEP),
                ]);
                if let [song] = songs.as_slice() {
                    let info = with(App::open_modal, (song.id.clone(), modal::SONG));
                    items.extend([None, radio("song", song.id.clone())]);
                    items.extend(goto("artist", icon::USER, &song.artist_id));
                    items.extend(goto("album", icon::ALBUM, &song.album_id));
                    let rate = submenu(icon::STAR, "Rate", RATE);
                    items.extend([item(icon::INFO, "Show song details", info), None, rate]);
                }
            }
            MenuKind::Album(a) => {
                let st = pairs! { icon::SAVE => "Add to Your Library", icon::SAVED => "Remove from Your Library" };
                items.extend([star(ALBUM, &a.id, a.starred, st), qpage("album", &a.id)]);
                if !a.artist_id.is_empty() {
                    items.push(radio("artist", a.artist_id.clone()));
                    items.extend(goto("artist", icon::USER, &a.artist_id));
                }
                let add = submenu(icon::PLUS, "Add to playlist", PLAYLISTS);
                items.extend([None, add, pin("album", &a.id)]);
            }
            MenuKind::Artist(a) => {
                let st = [(icon::USERPLUS, "Follow"), (icon::X, "Unfollow")];
                let follow = star(ARTIST, &a.id, a.starred, st);
                items.extend([follow, radio("artist", a.id.clone()), pin("artist", &a.id)]);
            }
            MenuKind::Playlist(p) => {
                items.extend([qpage("playlist", &p.id), None]);
                if app.owns(p) {
                    let dlg = |k| with(App::open_modal, (p.id.clone(), k));
                    let glyph = either(p.public, icon::LOCK, icon::GLOBE);
                    let label = either(p.public, "Make private", "Make public");
                    let args = (p.id.clone(), p.name.clone(), p.comment.clone(), !p.public);
                    let flip = with(App::edit_info, args);
                    items.extend([
                        item(icon::PENCIL, "Edit details", dlg(modal::EDIT)),
                        item(icon::MINUS, "Delete", dlg(modal::DELETE)),
                        None,
                        item(icon::MUSIC, "Create playlist", new_pl()),
                        None,
                        item(glyph, label, flip),
                    ]);
                }
                let add = submenu(icon::PLUS, "Add to other playlist", PLAYLISTS);
                items.extend([add, pin("playlist", &p.id)]);
            }
            _ => {}
        }
    }
    let is_user = matches!(menu.kind, MenuKind::User);
    let signs = |g: Option<char>, s| 28.0 * (u8::from(s > MAIN) + u8::from(g.is_some())) as f32;
    let width = |e: &Entry| {
        let (g, l, _, s) = e.as_ref()?;
        Some(theme::width(l, 14.0, Medium) + 37.0 + signs(*g, *s))
    };
    let least = either(is_user, 328.0, 250.0);
    let width = items.iter().filter_map(width).fold(least, f32::max);
    let width = width.min(360.0);
    let find = (level == PLAYLISTS).then(|| {
        let set_f = |f: String| act(move |a| a.menu.iter_mut().for_each(|m| m.find.clone_from(&f)));
        let field = find_field("Find a playlist", &menu.find, theme::MENU_HOVER, 4.0);
        container(field.on_input(set_f).padding([6, 8])).center_y(ROW)
    });
    let (mut top, mut list) = (0.0, Column::new());
    for row in items {
        let Some((glyph, label, message, sub)) = row else {
            (top, list) = (top + 1.0, list.push(rule()));
            continue;
        };
        let on = glyph == Some(icon::CHECK);
        let label = ell(label, width - 36.0 - signs(glyph, sub), 14.0, Medium).width(Fill);
        let label = label.color(either(on, ACCENT, tint(0.9)));
        let mut first = glyph.map(|g| match g {
            theme::fill::HEART => liked_art_r(16.0, 2.0),
            icon::SAVED | icon::X | icon::CHECK => icon(g, 16.0).color(ACCENT).into(),
            _ => icon(g, 16.0).color(SUB).into(),
        });
        let last = first.take_if(|_| is_user || on);
        let enter = act(move |a| {
            let menu = a.menu.iter_mut().filter(|m| m.sub != sub);
            menu.for_each(|m| (m.sub, m.sub_y) = (sub, top));
        });
        top += ROW;
        let msg = either(sub > MAIN, enter.clone(), message);
        let arrow = (sub > MAIN).then(|| icon(icon::CARET_RIGHT, 12.0));
        let row = entry(across![12; first, label, last, arrow], msg, ROW);
        list = list.push(match level {
            MAIN => mouse_area(row).on_enter(enter).into(),
            _ => row,
        });
    }
    let max_h = either(level == MAIN, room, room.min(400.0));
    let height = (top + either(find.is_some(), ROW, 0.0) + 8.0).min(max_h);
    let list = scroll(list).id(LAYER_SCROLL);
    panel(down![0; find, list], 4.0, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn song_menu_uses_caret_right_for_submenus() {
        let app = App::default();
        let song = Song {
            id: "s1".into(),
            title: "Song".into(),
            ..Default::default()
        };
        let m = Menu {
            kind: MenuKind::Song(vec![song], None),
            ..Default::default()
        };
        let (el, size) = menu(&app, &m, MAIN, 600.0);
        let settings = iced::Settings {
            fonts: theme::FONTS.into_iter().map(Into::into).collect(),
            default_font: theme::figtree(Normal),
            ..Default::default()
        };
        let mut ui = iced_test::Simulator::with_size(settings, (size.width, size.height), el);
        assert!(ui.find(icon::CARET_RIGHT.to_string()).is_ok());
        assert!(ui.find(icon::PLAY.to_string()).is_err());
    }
}
