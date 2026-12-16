use super::*;
use iced::widget::column;

pub(super) type Item = Option<(char, String, Message, bool)>;
pub(super) fn selected(
    action: impl Fn(Vec<Song>, Message) -> Message + Send + Sync + 'static,
) -> Message {
    task(move |a| {
        let Some(menu) = a.menu.take() else {
            return iced::Task::none();
        };
        let msg = match menu.kind {
            MenuKind::Song(s, remove) => action(s, remove.map_or(Message::Noop, |r| r.1)),
            _ => {
                a.menu = Some(menu);
                return iced::Task::none();
            }
        };
        a.update(msg)
    })
}

pub fn menu<'a>(app: &'a App, m: &'a Menu, level: u8) -> (El<'a>, f32, f32) {
    let w = [250.0, 328.0][usize::from(matches!(m.kind, MenuKind::User))];
    let entry = |r: Row<'a, Message>, msg: Message, h: f32| -> El<'a> {
        let hover = [theme::CLEAR, theme::MENU_HOVER, theme::MENU_HOVER];
        let b = button(container(r.spacing(12).align_y(Center)).center_y(Fill));
        let b = b.padding([0, 12]).height(h).width(Fill);
        let b = b.style(theme::btn(hover, [theme::tint(0.9); 3], 2.0));
        focusable(b.on_press(msg.clone()), Some(msg), 2.0, Some("layer"))
    };
    let section = |t: &'a str| -> El<'a> {
        let t = bold(t, 12.0).color(theme::tint(0.7));
        let t = container(t).padding(Padding::new(12.0).top(13));
        t.height(42).into()
    };
    let item = |l: &'a str, c: Option<char>, on: bool, tail: char, msg: Message| {
        let fg = if on { ACCENT } else { theme::tint(0.9) };
        let r = Row::new().push(c.map(|c| i(c, 16.0).color(fg)));
        let r = r.push(txt(l, 14.0).color(fg).width(Fill));
        entry(r.push(on.then(|| i(tail, 16.0).color(fg))), msg, 40.0)
    };
    let opener = |n: u8| {
        act(move |a| {
            let y = crate::app::cursor().1;
            let others = a.menu.iter_mut().filter(|m| m.sub != n);
            others.for_each(|m| (m.sub, m.sub_y) = (n, y));
        })
    };
    let boxed = |el: El<'a>, w: f32, h: f32, pad: u16| {
        let c = container(el).padding(pad).width(w).height(h);
        let r = [4.0, 8.0][usize::from(matches!(m.kind, MenuKind::Create))];
        (c.style(fill(theme::MENU, r)).into(), w, h)
    };
    let it = |c: char, l: &str, m: Message| Some((c, l.to_string(), m, false));
    let open = |n: u8, c: char, l: &str| Some((c, l.to_string(), opener(n), true));
    let user = app.session.as_ref().map(|s| &s.server);
    let queue = |r: &str| it(i::LISTPLUS, "Add to queue", Message::PlayCtx(r.into(), 2));
    let ids = |songs: Vec<Song>| songs.into_iter().map(|s| s.id).collect::<Vec<_>>();
    let pl_list = |skip: &str, add: &dyn Fn(Arc<str>) -> Message| {
        let mut items = vec![it(i::PLUS, "New playlist", add(Arc::from("")))];
        let pls =
            matching_playlists(app, &m.find).filter(|p| app.edits(p) && p.id.as_ref() != skip);
        for p in pls {
            if items.len() == 1 {
                items.push(None);
            }
            items.push(it(' ', &p.name, add(p.id.clone())));
        }
        items
    };
    let to_pl = |r: String, skip: &str| pl_list(skip, &|id| Message::AddCtx(r.clone(), id));
    let pin = |kind: &str, id: &str| {
        let r = format!("{kind}:{id}");
        let on = app.cfg.settings.pins.contains(&r);
        let label = format!("{} {kind}", ["Pin", "Unpin"][usize::from(on)]);
        let flip = |s: &mut Settings, r: String| match s.pins.contains(&r) {
            true => s.pins.retain(|p| *p != r),
            false => s.pins.push(r),
        };
        it(i::PIN, &label, set(flip, r))
    };
    let list: Vec<Item> = match &m.kind {
        MenuKind::Create => {
            let art = container(i(i::MUSIC, 24.0)).center(48);
            let art = art.style(fill(theme::tint(0.1), 24.0));
            let label = column![
                bold("Playlist", 16.0),
                sub("Create a playlist with songs", 14.0)
            ];
            let r = row![art, label.spacing(2)].spacing(12).align_y(Center);
            let msg = Message::PlNew(String::new(), Vec::new());
            let hover = [theme::CLEAR, theme::tint(0.1), theme::tint(0.1)];
            let b = button(r).padding(8).width(Fill);
            let b = b.style(theme::btn(hover, [TEXT; 3], 6.0));
            let b = b.on_press(msg.clone());
            return boxed(focusable(b, Some(msg), 6.0, Some("layer")), 367.0, 72.0, 4);
        }
        MenuKind::View if app.route.starts_with("discography:") => {
            let arrow = [i::ARROW_DOWN, i::ARROW_UP][usize::from(app.disc_old)];
            let sort = |l: &'a str, name: bool| {
                let on = app.disc_name == name;
                let m = task(move |a| {
                    (a.menu, a.disc_old, a.disc_name) = (None, on && !a.disc_old, name);
                    a.disc_load()
                });
                item(l, None, on, arrow, m)
            };
            let grid = app.cfg.settings.disc_grid;
            let view = |l: &'a str, c: char, on: bool| {
                let m = set(|s, v| s.disc_grid = v, on);
                item(l, Some(c), grid == on, i::CHECK, m)
            };
            let col = column![
                section("Sort by"),
                sort("Release date", false),
                sort("Name", true),
                section("View as"),
                view("List", i::LIST, false),
                view("Grid", i::GRID, true),
            ];
            return boxed(col.into(), 160.0, 42.0 * 2.0 + 40.0 * 4.0 + 8.0, 4);
        }
        MenuKind::View => {
            let (key, desc) = (app.pl_sort & 15, app.pl_sort & 16 != 0);
            let sorts = app.route.starts_with("playlist:").then(|| {
                let arrow = [i::ARROW_UP, i::ARROW_DOWN][usize::from(desc)];
                let rows = ORDER.iter().zip(0u8..).map(|(l, n)| {
                    let next = match n {
                        0 => 0,
                        _ if n == key => app.pl_sort ^ 16,
                        _ => n | (16 * u8::from(n == 4)),
                    };
                    let tail = if n == 0 { i::CHECK } else { arrow };
                    let m = act(move |a| (a.menu, a.pl_sort) = (None, next));
                    item(l, None, n == key, tail, m)
                });
                column![section("Sort by")].extend(rows)
            });
            let views = [("Compact", i::COMPACT, true), ("List", i::LIST, false)];
            let views = views.map(|(l, c, v)| {
                let on = app.cfg.settings.compact == v;
                item(l, Some(c), on, i::CHECK, set(|s, b| s.compact = b, v))
            });
            let n = sorts.as_ref().map_or(0, |_| ORDER.len());
            let h = 42.0 * (1 + usize::from(n > 0)) as f32 + 40.0 * (n + 2) as f32 + 8.0;
            let col = Column::new()
                .push(sorts)
                .push(section("View as"))
                .extend(views);
            return boxed(col.into(), 160.0, h, 4);
        }
        MenuKind::LibSort => {
            let sort = app.cfg.settings.lib_sort;
            let rows = LIB_SORTS.iter().zip(0u8..);
            let rows = rows
                .map(|(l, n)| item(l, None, n == sort, i::CHECK, set(|s, n| s.lib_sort = n, n)));
            let views = LIB_VIEWS.iter().zip(0u8..).map(|(&c, v)| {
                let on = app.cfg.settings.lib_view == v;
                let fg = if on { ACCENT } else { SUB };
                let b = button(i(c, 16.0).color(fg).center()).width(48).height(32);
                let [a, h] = [theme::tint(f32::from(on) * 0.1), theme::tint(0.1)];
                let b = b.style(theme::btn([a, h, h], [fg; 3], 4.0));
                b.on_press(set(|s, v| s.lib_view = v, v)).into()
            });
            let views = container(Row::with_children(views)).padding(4);
            let col = column![section("Sort by")].extend(rows);
            let line = container(rule()).padding(padding::top(2).bottom(3));
            let col = col.push(line).push(section("View as"));
            let col = col.push(views.style(fill(ELEVATED, 4.0)));
            let h = 42.0 * 2.0 + 40.0 * 3.0 + 6.0 + 40.0 + 8.0;
            return boxed(col.into(), 208.0, h, 4);
        }
        MenuKind::Disc => {
            let Some((id, f, _, albums)) = disc_args(app) else {
                return boxed(Space::new().into(), 0.0, 0.0, 0);
            };
            let has = |g: &str| g == "all" || albums.iter().any(|x| kind(x).1 == g);
            let rows = GROUPS.iter().filter(|(g, _)| has(g)).map(|(g, l)| {
                let l = if *g == "all" { "All" } else { l };
                let m = go("discography", &format!("{id}:{g}"));
                item(l, None, f == *g, i::CHECK, m)
            });
            let rows: Vec<El> = rows.collect();
            let h = 40.0 * rows.len() as f32 + 8.0;
            return boxed(Column::with_children(rows).into(), 160.0, h, 4);
        }
        MenuKind::Columns => {
            let st = &app.cfg.settings;
            let album = in_album(app);
            let dated = app.route.starts_with("playlist:")
                || (app.route == "liked" || app.route.split(':').next() == Some("songs"));
            let check = |l: &'a str, on: bool, msg: Message| {
                let c = container(on.then(|| i(i::CHECK, 12.0).color(BG))).center(16);
                let border = iced::Border::default().rounded(2);
                let border = border.width(f32::from(!on)).color(SUB);
                let bg = if on { ACCENT } else { Color::TRANSPARENT };
                let c = c.style(move |_| container::Style::default().background(bg).border(border));
                let fg = if on { ACCENT } else { theme::tint(0.9) };
                entry(row![txt(l, 14.0).color(fg).width(Fill), c], msg, 48.0)
            };
            let flip = |l, on: bool, f: fn(&mut Settings, bool)| check(l, on, set(f, !on));
            let rows = [
                (!album).then(|| flip("Album", !st.hide_album, |s, b| s.hide_album = !b)),
                dated.then(|| flip("Date added", !st.hide_added, |s, b| s.hide_added = !b)),
                album.then(|| flip("Plays", !st.hide_plays, |s, b| s.hide_plays = !b)),
                Some(flip("Rating", st.ratings, |s, b| s.ratings = b)),
                (!album).then(|| flip("Plays", st.plays, |s, b| s.plays = b)),
                Some(flip("Duration", !st.hide_duration, |s, b| {
                    s.hide_duration = !b
                })),
            ];
            let n = rows.iter().flatten().count();
            let col = column![section("Columns")].extend(rows.into_iter().flatten());
            return boxed(col.into(), 160.0, 42.0 + 48.0 * n as f32 + 8.0, 4);
        }
        MenuKind::Song(v, _) if level == 2 && v.len() == 1 => {
            let id = &v[0].id;
            let cur = app.ratings.get(id).copied().unwrap_or(v[0].user_rating);
            let stars = (1..=5u8).map(|n| {
                let m = Message::Rate(id.clone(), if n == cur { 0 } else { n });
                let b = theme::sq(i(i::STAR, 20.0).center(), 36.0);
                let b = b.style(theme::link(if n <= cur { ACCENT } else { SUB }));
                focusable(b.on_press(m.clone()), Some(m), 18.0, Some("layer"))
            });
            return boxed(Row::with_children(stars).into(), 192.0, 48.0, 6);
        }
        MenuKind::User => {
            let url = user.map_or(String::new(), |s| s.url.clone());
            let account = task(move |a| {
                a.menu = None;
                let (cmd, pre): (&str, &[&str]) = match std::env::consts::OS {
                    "windows" => ("cmd", &["/c", "start", ""]),
                    "macos" => ("open", &[]),
                    _ => ("xdg-open", &[]),
                };
                match std::process::Command::new(cmd).args(pre).arg(&url).spawn() {
                    Ok(mut c) => drop(std::thread::spawn(move || c.wait())),
                    Err(e) => return a.toast(&format!("Could not open the browser. {e}")),
                }
                iced::Task::none()
            });
            let active = |s: &&Server| app.cfg.active.as_ref() != Some(&s.id);
            let others = app.cfg.servers.iter().filter(active).map(|s| {
                let label = format!("Switch to {}", s.name);
                it(' ', &label, Message::UseServer(s.id.clone()))
            });
            let account = it(i::EXTERNAL, "Account", account);
            let profile = it(' ', "Profile", Message::Nav("profile".into()));
            let recents = it(' ', "Recents", Message::Nav("albums:recent".into()));
            let settings = it(' ', "Settings", Message::Nav("settings".into()));
            let out = it(' ', "Log out", Message::LogOut);
            let top = [account, profile, recents, settings];
            top.into_iter().chain(others).chain([out]).collect()
        }
        MenuKind::Song(..) if level == 1 => pl_list("", &|pid| {
            selected(move |songs, _| {
                if pid.is_empty() {
                    let name = match &songs[..] {
                        [s] => s.title.to_string(),
                        _ => String::new(),
                    };
                    Message::PlNew(name, ids(songs))
                } else {
                    Message::PlAdd(pid.clone(), ids(songs))
                }
            })
        }),
        MenuKind::Song(..) if level == 3 => {
            let set = |secs: Option<u16>| task(move |a| a.sleep(secs));
            let mins =
                [5, 10, 15, 30, 45].map(|n| it(' ', &format!("{n} minutes"), set(Some(n * 60))));
            let hour = it(' ', "1 hour", set(Some(3600)));
            let end = it(' ', "End of track", set(Some(0)));
            let off = match app.sleep {
                Some(Some(at)) => {
                    let left = at.saturating_duration_since(std::time::Instant::now());
                    format!("Turn off timer ({} min left)", left.as_secs().div_ceil(60))
                }
                _ => "Turn off timer".into(),
            };
            let off = app.sleep.and_then(|_| it(' ', &off, set(None)));
            let off = off.map(|o| [None, Some(o)]);
            let all = mins.into_iter().chain([hour, end]);
            all.chain(off.into_iter().flatten()).collect()
        }
        MenuKind::Song(songs, remove) => {
            let on = songs.iter().all(|s| app.is_starred(&s.id, s.starred));
            let liked = usize::from(app.route == "liked");
            let like = [
                "Add to Liked Songs",
                ["Remove from your Liked Songs", "Remove from Liked Songs"][liked],
            ];
            let q = |next| selected(move |songs, _| Message::Queue(songs, next));
            let mut v = vec![open(1, i::PLUS, "Add to playlist")];
            let remove = remove.iter();
            v.extend(remove.map(|(t, _)| it(i::MINUS, t, selected(|_, remove| remove))));
            let star = selected(move |songs, _| Message::Star(2, ids(songs), !on));
            let k = usize::from(on);
            v.push(it(['\0', [i::SAVED, '\0'][liked]][k], like[k], star));
            v.push(it(i::LISTPLUS, "Add to queue", q(false)));
            v.push(it(i::QUEUE, "Play next", q(true)));
            v.push(open(3, i::CLOCK, "Sleep timer"));
            if let [s] = &songs[..] {
                let radio = Message::Radio(s.id.clone());
                v.extend([None, it(i::RADIO, "Go to song radio", radio)]);
                let links = [("artist", &s.artist_id), ("album", &s.album_id)].into_iter();
                let links =
                    links.filter(|(k, id)| !id.is_empty() && app.route != format!("{k}:{id}"));
                v.extend(links.map(|(k, id)| {
                    let c = if k == "artist" { i::USER } else { i::ALBUM };
                    it(c, &format!("Go to {k}"), go(k, id))
                }));
                let info = Message::Modal(s.id.clone(), 5);
                v.extend([it(i::INFO, "Show song details", info), None]);
                v.push(open(2, i::STAR, "Rate"));
            }
            v
        }
        MenuKind::Album(a) if level == 1 => to_pl(format!("album:{}", a.id), ""),
        MenuKind::Album(a) => {
            let k = usize::from(app.star_state(1, &a.id).unwrap_or(a.starred));
            let save = ["Add to Your Library", "Remove from Your Library"][k];
            let star = Message::Star(1, vec![a.id.clone()], k == 0);
            let r = format!("album:{}", a.id);
            let mut v = vec![it([i::SAVE, i::SAVED][k], save, star), queue(&r)];
            let art = Some(&a.artist_id).filter(|id| !id.is_empty());
            let radio =
                art.map(|id| it(i::RADIO, "Go to artist radio", Message::Radio(id.clone())));
            let art = art.filter(|id| app.route != format!("artist:{id}"));
            v.extend(radio);
            v.extend(art.map(|id| it(i::USER, "Go to artist", go("artist", id))));
            v.extend([
                None,
                open(1, i::PLUS, "Add to playlist"),
                pin("album", &a.id),
            ]);
            v
        }
        MenuKind::Artist(a) => {
            let radio = Message::Radio(a.id.clone());
            let on = app.star_state(0, &a.id).unwrap_or(a.starred);
            let star = Message::Star(0, vec![a.id.clone()], !on);
            let k = usize::from(on);
            let follow = it([i::USERPLUS, i::X][k], ["Follow", "Unfollow"][k], star);
            let radio = it(i::RADIO, "Go to artist radio", radio);
            vec![follow, radio, pin("artist", &a.id)]
        }
        MenuKind::Playlist(p) if level == 1 => to_pl(format!("playlist:{}", p.id), &p.id),
        MenuKind::Playlist(p) => {
            let mut v = vec![queue(&format!("playlist:{}", p.id)), None];
            if app.owns(p) {
                let modal = |n| Message::Modal(p.id.clone(), n);
                let (c, l) =
                    [(i::GLOBE, "Make public"), (i::LOCK, "Make private")][usize::from(p.public)];
                let flip =
                    Message::Edit(p.id.clone(), p.name.clone(), p.comment.clone(), !p.public);
                let new = Message::PlNew(String::new(), Vec::new());
                v.extend([
                    it(i::PENCIL, "Edit details", modal(1)),
                    it(i::MINUS, "Delete", modal(2)),
                    None,
                    it(i::MUSIC, "Create playlist", new),
                    None,
                    it(c, l, flip),
                ]);
            }
            v.extend([
                open(1, i::PLUS, "Add to other playlist"),
                pin("playlist", &p.id),
            ]);
            v
        }
    };
    let head = (level == 1).then(|| -> El<'a> {
        let hover = [theme::MENU_HOVER; 2];
        let style = theme::input(hover, hover, [0.0; 2], 4.0);
        let t = text_input("Find a playlist", &m.find).on_submit(Message::Noop);
        let t = t.on_input(|v| act(move |a| a.menu.iter_mut().for_each(|m| m.find = v.clone())));
        let t = t.icon(theme::glass(16.0, 8.0)).style(style).size(14);
        container(t.padding([6, 8])).center_y(40).into()
    });
    let flag = |b: bool| 28.0 * f32::from(b);
    let w = list
        .iter()
        .flatten()
        .map(|(c, l, _, sub)| theme::width(l, 14.0, Medium) + 37.0 + flag(*sub) + flag(*c != ' '))
        .fold(w, f32::max)
        .min(360.0);
    let seps = list.iter().filter(|x| x.is_none()).count();
    let n = list.len() - seps + usize::from(head.is_some());
    let h = (n as f32 * 40.0 + seps as f32 + 8.0).min([f32::MAX, 400.0][usize::from(level > 0)]);
    let rows = list.into_iter().map(|x| match x {
        Some((c, l, msg, sub)) => {
            let room = w - 36.0 - flag(sub) - flag(c != ' ');
            let label = ell(l, room, 14.0, Medium);
            let arrow = sub.then(|| i(i::PLAY, 12.0));
            let icon: Option<El> = match c {
                ' ' => None,
                '\0' => Some(liked_art(16.0)),
                i::SAVED => Some(i(i::SAVED, 16.0).color(ACCENT).into()),
                i::X => Some(i(i::X, 16.0).color(ACCENT).into()),
                c => Some(i(c, 16.0).into()),
            };
            let r = match matches!(m.kind, MenuKind::User) {
                true => Row::new().push(label.width(Fill)).push(icon),
                false => Row::new().push(icon).push(label.width(Fill)),
            };
            let enter = if sub { msg.clone() } else { opener(0) };
            let e = entry(r.push(arrow), msg, 40.0);
            match level == 0 {
                true => mouse_area(e).on_enter(enter).into(),
                false => e,
            }
        }
        None => rule(),
    });
    let list = scroll(Column::with_children(rows));
    boxed(Column::new().push(head).push(list).into(), w, h, 4)
}
