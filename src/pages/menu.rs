use super::*;

const ROW: f32 = 40.0;
const LABEL: f32 = 42.0;
const AROUND: f32 = 8.0;
const MAIN: u8 = 0;
const PLAYLISTS: u8 = 1;
const RATE: u8 = 2;
const SLEEP: u8 = 3;

type MenuPanel<'a> = (El<'a>, Size);
type Change = fn(&mut Settings, bool);
enum Entry {
    Sep,
    Row(Option<char>, Cow<'static, str>, Message, u8),
}
use Entry::Sep;

fn panel<'a>(content: impl Into<El<'a>>, radius: f32, width: f32, height: f32) -> MenuPanel<'a> {
    let content = container(content).padding(4).width(width).height(height);
    let content = content.style(fill(theme::MENU, radius));
    (content.into(), Size::new(width, height))
}

fn entry<'a>(content: Row<'a, Message>, message: Message, height: f32) -> El<'a> {
    let shades = [CLEAR, theme::MENU_HOVER, theme::MENU_HOVER];
    let style = theme::btn(shades, [tint(0.9); 3], 2.0);
    let entry = press(content.height(height).width(Fill), [0, 12], style, None);
    focus_btn(entry, message, 2.0, true)
}

fn choice<'a>(label: &'a str, glyph: Option<char>, on: bool, mark: char, pick: Message) -> El<'a> {
    let color = either(on, ACCENT, tint(0.9));
    let glyph = glyph.map(|g| icon(g, 16.0).color(color));
    let mark = on.then(|| icon(mark, 16.0).color(color));
    let text = txt(label, 14.0).color(color).width(Fill);
    entry(across![12; glyph, text, mark], pick, ROW)
}

fn choices<'a, const N: usize>(g: [(&'a str, Vec<El<'a>>); N], w: f32, r: f32) -> MenuPanel<'a> {
    let (mut content, mut height, mut first) = (Column::new(), AROUND, true);
    for (label, rows) in g.into_iter().filter(|(_, rows)| !rows.is_empty()) {
        if w > 160.0 && !first {
            content = content.push(container(rule()).padding(padding::top(2).bottom(3)));
            height += 6.0;
        }
        let head = (!label.is_empty()).then(|| {
            let text = bold(label, 12.0).color(tint(0.7));
            let pad = Padding::new(12.0).top(13);
            container(text).padding(pad).height(LABEL)
        });
        height += rows.len() as f32 * r + either(head.is_some(), LABEL, 0.0);
        content = content.push(head).extend(rows);
        first = false;
    }
    panel(content, 4.0, w, height)
}

fn item(icon: impl Into<Option<char>>, label: impl Into<Cow<'static, str>>, m: Message) -> Entry {
    Entry::Row(icon.into(), label.into(), m, MAIN)
}

fn submenu(glyph: char, label: &'static str, submenu: u8) -> Entry {
    Entry::Row(Some(glyph), label.into(), Message::Noop, submenu)
}

fn selected(action: impl Fn(Vec<Song>, Message) -> Message + Send + Sync + 'static) -> Message {
    task(move |a| {
        let is_song = |m: &mut Menu| matches!(m.kind, MenuKind::Song(..));
        let Some(MenuKind::Song(songs, remove)) = a.menu.take_if(is_song).map(|m| m.kind) else {
            return iced::Task::none();
        };
        a.update(action(songs, remove.map_or(Message::Noop, |(_, r)| r)))
    })
}

pub fn menu<'a>(app: &'a App, menu: &'a Menu, level: u8, room: f32) -> MenuPanel<'a> {
    let s = &app.cfg.settings;
    match &menu.kind {
        MenuKind::Create => {
            let glyph = container(icon(icon::MUSIC, 24.0)).center(48);
            let label = down![2; bold("Playlist", 16.0), sub("Create a playlist with songs", 14.0)];
            let content = across![12; glyph.style(fill(tint(0.1), 24.0)), label];
            let style = theme::btn([0.0, 0.1, 0.1].map(tint), [TEXT; 3], 6.0);
            let entry = press(content.width(Fill), 8, style, None);
            let create = Message::CreatePlaylist(String::new(), Vec::new());
            return panel(focus_btn(entry, create, 6.0, true), 8.0, 367.0, 72.0);
        }
        MenuKind::View => {
            let list = ("List", icon::LIST, false);
            let (grid, compact) = (("Grid", icon::GRID, true), ("Compact", icon::COMPACT, true));
            let of_grid: (_, _, Change) = ([list, grid], s.disc_grid, |s, on| s.disc_grid = on);
            let of_rows: (_, _, Change) = ([compact, list], s.compact, |s, on| s.compact = on);
            let (sorts, (views, saved, change)) = match route_kind(app) {
                "discography" => {
                    let arrow = either(app.artist.reversed, icon::ARROW_UP, icon::ARROW_DOWN);
                    let sorts =
                        [("Release date", false), ("Name", true)].map(|(label, by_name)| {
                            let on = app.artist.by_name == by_name;
                            let pick = task(move |a| {
                                (a.menu, a.artist.reversed, a.artist.by_name) =
                                    (None, on && !a.artist.reversed, by_name);
                                a.load_near()
                            });
                            choice(label, None, on, arrow, pick)
                        });
                    (sorts.into(), of_grid)
                }
                "playlist" => {
                    let saved = app.playlist_sort;
                    let arrow = either(saved & SORT_DOWN != 0, icon::ARROW_DOWN, icon::ARROW_UP);
                    let sorts = ORDER.iter().zip(0..).map(|(label, sort)| {
                        let on = sort == saved & SORT_KEY;
                        let next = match sort {
                            0 => 0,
                            _ if on => saved ^ SORT_DOWN,
                            4 => 4 | SORT_DOWN,
                            _ => sort,
                        };
                        let pick = act(move |a| (a.menu, a.playlist_sort) = (None, next));
                        choice(label, None, on, either(sort == 0, icon::CHECK, arrow), pick)
                    });
                    (sorts.collect(), of_rows)
                }
                _ => (Vec::new(), of_rows),
            };
            let views =
                views.map(|(l, g, v)| choice(l, Some(g), v == saved, icon::CHECK, set(change, v)));
            return choices([("Sort by", sorts), ("View as", views.into())], 160.0, ROW);
        }
        MenuKind::LibSort => {
            let sorts = LIB_SORTS.iter().zip(0..).map(|(l, n)| {
                let pick = set(|s, v| s.lib_sort = v, n);
                choice(l, None, n == s.lib_sort, icon::CHECK, pick)
            });
            let views = LIB_VIEWS.iter().zip(0..).map(|(&g, v)| {
                let on = s.lib_view == v;
                let color = either(on, ACCENT, SUB);
                let style = theme::btn([either(on, 0.1, 0.0), 0.1, 0.1].map(tint), [color; 3], 4.0);
                let btn = square(icon(g, 16.0).color(color).center(), 32.0, style, None);
                focus_btn(btn.width(48), set(|s, v| s.lib_view = v, v), 4.0, true)
            });
            let views = container(Row::with_children(views).padding(4)).style(fill(ELEVATED, 4.0));
            let groups = pairs! { "Sort by" => sorts.collect(), "View as" => vec![views.into()] };
            return choices(groups, 208.0, ROW);
        }
        MenuKind::Disc => {
            let Some(Discography(id, group, _, albums)) = Discography::of(app) else {
                return panel(Space::new(), 4.0, 0.0, 0.0);
            };
            let has = |(g, _): &&(&str, &str)| has_group(albums, g);
            let rows = GROUPS.iter().filter(has).map(|(g, l)| {
                let open = go("discography", &format!("{id}:{g}"));
                let label = either(*g == "all", "All", l);
                choice(label, None, *g == group, icon::CHECK, open)
            });
            return choices([("", rows.collect())], 160.0, ROW);
        }
        MenuKind::Columns => {
            let is_album = in_album(app);
            let dates = matches!(route_kind(app), "playlist" | "liked" | "songs");
            let check = |(_, label, on, change): (bool, _, bool, Change)| {
                let mark = container(on.then(|| icon(icon::CHECK, 12.0).color(BG))).center(16);
                let (color, bg) = either(on, (ACCENT, ACCENT), (tint(0.9), CLEAR));
                let edge = border::rounded(2).width(f32::from(!on)).color(SUB);
                let style = container::Style::default().background(bg).border(edge);
                let label = txt(label, 14.0).color(color).width(Fill);
                let row = across![12; label, mark.style(move |_| style)];
                entry(row, set(change, !on), 48.0)
            };
            let (al, ad, pl, du) = (s.hide_album, s.hide_added, s.hide_plays, s.hide_duration);
            let rows: [(bool, &str, bool, Change); 6] = [
                (!is_album, "Album", !al, |s, v| s.hide_album = !v),
                (dates, "Date added", !ad, |s, v| s.hide_added = !v),
                (is_album, "Plays", !pl, |s, v| s.hide_plays = !v),
                (true, "Rating", s.ratings, |s, v| s.ratings = v),
                (!is_album, "Plays", s.plays, |s, v| s.plays = v),
                (true, "Duration", !du, |s, v| s.hide_duration = !v),
            ];
            let rows = rows.into_iter().filter(|r| r.0).map(check).collect();
            return choices([("Columns", rows)], 160.0, 48.0);
        }
        MenuKind::Song(s, _) if level == RATE && s.len() == 1 => {
            return panel(stars(app, &s[0], SUB, true).padding(2), 4.0, 192.0, 48.0);
        }
        _ => {}
    }
    let ids: fn(Vec<Song>) -> Vec<Id> = |s| s.into_iter().map(|s| s.id).collect();
    let items = if level == PLAYLISTS {
        let (route, skip) = match &menu.kind {
            MenuKind::Album(a) => (Some(format!("album:{}", a.id)), ""),
            MenuKind::Playlist(p) => (Some(format!("playlist:{}", p.id)), &*p.id),
            _ => (None, ""),
        };
        let add = |pl: Id| match route.clone() {
            Some(r) => task(move |a| a.add_page(r.clone(), pl.clone())),
            None => selected(move |songs, _| match &songs[..] {
                _ if !pl.is_empty() => Message::AddToPlaylist(pl.clone(), ids(songs)),
                [song] => Message::CreatePlaylist(song.title.to_string(), ids(songs)),
                _ => Message::CreatePlaylist(String::new(), ids(songs)),
            }),
        };
        let mut pls = matching_playlists(app, &menu.find);
        pls.retain(|(_, p)| app.edits(p) && &*p.id != skip);
        let mut items = vec![item(icon::PLUS, "New playlist", add(Id::from("")))];
        items.extend((!pls.is_empty()).then_some(Sep));
        let pls = pls.into_iter();
        items.extend(pls.map(|(_, p)| item(None, p.name.to_string(), add(p.id.clone()))));
        items
    } else if level == SLEEP && matches!(menu.kind, MenuKind::Song(..)) {
        let after = |secs| task(move |a| a.sleep(secs));
        let mins = [5, 10, 15, 30, 45].map(|n| (Cow::Owned(format!("{n} minutes")), n * 60));
        let more = [(Cow::from("1 hour"), 3600), (Cow::from("End of track"), 0)];
        let row = |(l, s)| {
            let on = app.sleep.is_some_and(|x| x.0 == s);
            item(on.then_some(icon::CHECK), l, after(Some(s)))
        };
        let mut items: Vec<_> = mins.into_iter().chain(more).map(row).collect();
        if let Some((_, end)) = app.sleep {
            let label: Cow<'static, str> = end.map_or("Turn off timer".into(), |end| {
                let left = end.saturating_duration_since(std::time::Instant::now());
                format!("Turn off timer ({} min left)", left.as_secs().div_ceil(60)).into()
            });
            items.extend([Sep, item(None, label, after(None))]);
        }
        items
    } else {
        let star = |k, id: &Id, on, states: [(char, &'static str); 2]| {
            let on = app.star_state(k, id).unwrap_or(on);
            let (g, l) = states[usize::from(on)];
            item(g, l, Message::Star(k, vec![id.clone()], !on))
        };
        let qpage = |k, id: &str| {
            let msg = Message::PlayPage(format!("{k}:{id}"), 2);
            item(icon::LISTPLUS, "Add to queue", msg)
        };
        let radio = |k, id: &Id| {
            let label = format!("Go to {k} radio");
            item(icon::RADIO, label, Message::Radio(id.clone()))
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
                let mut items = vec![item(icon::EXTERNAL, "Account", task(App::open_account))];
                let nav = pairs! {
                    "Profile" => "profile", "Recents" => "albums:recent", "Settings" => "settings"
                };
                items.extend(nav.map(|(l, r)| item(None, l, Message::Nav(r.into()))));
                let servers = app.cfg.servers.iter();
                let others = servers.filter(|s| app.cfg.active.as_ref() != Some(&s.id));
                items.extend(others.map(|s| {
                    let label = format!("Switch to {} on {}", s.user, s.name);
                    item(None, label, Message::UseServer(s.id.clone()))
                }));
                items.push(item(None, "Log out", Message::LogOut));
                items
            }
            MenuKind::Song(songs, remove) => {
                let liked = |s: &Song| app.star_state(SONG, &s.id).unwrap_or(s.starred);
                let on = songs.iter().all(liked);
                let (label, glyph) = match (on, app.route == "liked") {
                    (false, _) => ("Add to Liked Songs", theme::fill::HEART),
                    (_, true) => ("Remove from Liked Songs", theme::fill::HEART),
                    _ => ("Remove from your Liked Songs", icon::SAVED),
                };
                let like = selected(move |songs, _| Message::Star(SONG, ids(songs), !on));
                let queue =
                    |next| selected(move |s, _| task(move |a| a.add_to_queue(s.clone(), next)));
                let mut items = vec![submenu(icon::PLUS, "Add to playlist", PLAYLISTS)];
                let drop = remove.as_ref();
                items.extend(drop.map(|r| item(icon::MINUS, r.0, selected(|_, r| r))));
                items.extend([
                    item(glyph, label, like),
                    item(icon::LISTPLUS, "Add to queue", queue(false)),
                    item(icon::QUEUE, "Play next", queue(true)),
                    submenu(icon::CLOCK, "Sleep timer", SLEEP),
                ]);
                if let [song] = songs.as_slice() {
                    let details = Message::Modal(song.id.clone(), modal::SONG);
                    items.extend([Sep, radio("song", &song.id)]);
                    items.extend(goto("artist", icon::USER, &song.artist_id));
                    items.extend(goto("album", icon::ALBUM, &song.album_id));
                    items.extend([item(icon::INFO, "Show song details", details), Sep]);
                    items.push(submenu(icon::STAR, "Rate", RATE));
                }
                items
            }
            MenuKind::Album(a) => {
                let states = pairs! {
                    icon::SAVE => "Add to Your Library", icon::SAVED => "Remove from Your Library"
                };
                let mut items = vec![star(ALBUM, &a.id, a.starred, states), qpage("album", &a.id)];
                if !a.artist_id.is_empty() {
                    items.push(radio("artist", &a.artist_id));
                    items.extend(goto("artist", icon::USER, &a.artist_id));
                }
                let add = submenu(icon::PLUS, "Add to playlist", PLAYLISTS);
                items.extend([Sep, add, pin("album", &a.id)]);
                items
            }
            MenuKind::Artist(a) => {
                let states = [(icon::USERPLUS, "Follow"), (icon::X, "Unfollow")];
                let follow = star(ARTIST, &a.id, a.starred, states);
                vec![follow, radio("artist", &a.id), pin("artist", &a.id)]
            }
            MenuKind::Playlist(p) => {
                let mut items = vec![qpage("playlist", &p.id), Sep];
                if app.owns(p) {
                    let dialog = |k| Message::Modal(p.id.clone(), k);
                    let glyph = either(p.public, icon::LOCK, icon::GLOBE);
                    let label = either(p.public, "Make private", "Make public");
                    let (name, note) = (p.name.clone(), p.comment.clone());
                    let flip = Message::EditPlaylist(p.id.clone(), name, note, !p.public);
                    let create = Message::CreatePlaylist(String::new(), Vec::new());
                    items.extend([
                        item(icon::PENCIL, "Edit details", dialog(modal::EDIT)),
                        item(icon::MINUS, "Delete", dialog(modal::DELETE)),
                        Sep,
                        item(icon::MUSIC, "Create playlist", create),
                        Sep,
                        item(glyph, label, flip),
                    ]);
                }
                let add = submenu(icon::PLUS, "Add to other playlist", PLAYLISTS);
                items.extend([add, pin("playlist", &p.id)]);
                items
            }
            _ => Vec::new(),
        }
    };
    let is_user = matches!(menu.kind, MenuKind::User);
    let part = |on: bool| either(on, 28.0, 0.0);
    let signs = |g: Option<char>, s: u8| part(s > MAIN) + part(g.is_some());
    let width = |e: &Entry| match e {
        Entry::Row(g, l, _, s) => Some(theme::width(l, 14.0, Medium) + 37.0 + signs(*g, *s)),
        Sep => None,
    };
    let least = either(is_user, 328.0, 250.0);
    let width = items.iter().filter_map(width).fold(least, f32::max);
    let width = width.min(360.0);
    let find = (level == PLAYLISTS).then(|| {
        let set_find =
            move |f: String| act(move |a| a.menu.iter_mut().for_each(|m| m.find.clone_from(&f)));
        let field = find_field("Find a playlist", &menu.find, theme::MENU_HOVER, 4.0);
        container(field.on_input(set_find).padding([6, 8])).center_y(ROW)
    });
    let lines = items.iter().filter(|e| matches!(e, Sep)).count();
    let rows = items.len() - lines + usize::from(find.is_some());
    let height = rows as f32 * ROW + lines as f32 + AROUND;
    let height = height.min(either(level == MAIN, room, room.min(400.0)));
    let (mut top, mut list) = (0.0, Column::new());
    for row in items {
        let Entry::Row(glyph, label, message, submenu) = row else {
            top += 1.0;
            list = list.push(rule());
            continue;
        };
        let room = width - 36.0 - signs(glyph, submenu);
        let on = glyph == Some(icon::CHECK);
        let label = ell(label, room, 14.0, Medium).width(Fill);
        let label = label.color(either(on, ACCENT, tint(0.9)));
        let mut first = glyph.map(|g| match g {
            theme::fill::HEART => liked_art(16.0),
            icon::SAVED | icon::X | icon::CHECK => icon(g, 16.0).color(ACCENT).into(),
            _ => icon(g, 16.0).color(SUB).into(),
        });
        let last = first.take_if(|_| is_user || on);
        let arrow = (submenu > MAIN).then(|| icon(icon::PLAY, 12.0));
        let enter = act(move |a| {
            let menu = a.menu.iter_mut().filter(|m| m.sub != submenu);
            menu.for_each(|m| (m.sub, m.sub_y) = (submenu, top));
        });
        top += ROW;
        let msg = either(submenu > MAIN, enter.clone(), message);
        let row = entry(across![12; first, label, last, arrow], msg, ROW);
        list = match level {
            MAIN => list.push(mouse_area(row).on_enter(enter)),
            _ => list.push(row),
        };
    }
    let list = scroll(list).id(LAYER_SCROLL);
    panel(down![0; find, list], 4.0, width, height)
}
