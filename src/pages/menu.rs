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
type Items = Vec<Option<Item>>;
struct Item(Option<char>, String, Message, bool);

fn panel<'a>(content: impl Into<El<'a>>, radius: f32, width: f32, height: f32) -> MenuPanel<'a> {
    let content = container(content).padding(4).width(width).height(height);
    let content = content.style(fill(theme::MENU, radius));
    (content.into(), Size::new(width, height))
}

fn entry<'a>(content: Row<'a, Message>, message: Message, height: f32) -> El<'a> {
    let shades = [CLEAR, theme::MENU_HOVER, theme::MENU_HOVER];
    let content = container(content.spacing(12).align_y(Center));
    let entry = button(content.center_y(Fill)).padding([0, 12]);
    let entry = entry.style(theme::btn(shades, [tint(0.9); 3], 2.0));
    layer_btn(entry.width(Fill).height(height), message, 2.0)
}

fn section_label<'a>(label: &'a str) -> El<'a> {
    let label = container(bold(label, 12.0).color(tint(0.7)));
    let label = label.padding(Padding::new(12.0).top(13));
    label.height(LABEL).into()
}

fn choice<'a>(label: &'a str, glyph: Option<char>, on: bool, mark: char, pick: Message) -> El<'a> {
    let color = either(on, ACCENT, tint(0.9));
    let glyph = glyph.map(|glyph| icon(glyph, 16.0).color(color));
    let mark = on.then(|| icon(mark, 16.0).color(color));
    let label = txt(label, 14.0).color(color).width(Fill);
    entry(row![glyph, label, mark], pick, ROW)
}

fn choices<'a, const N: usize>(groups: [(&'a str, Vec<El<'a>>); N], row: f32) -> MenuPanel<'a> {
    let (mut content, mut height) = (Column::new(), AROUND);
    for (label, rows) in groups.into_iter().filter(|(_, rows)| !rows.is_empty()) {
        let label = (!label.is_empty()).then(|| section_label(label));
        height += rows.len() as f32 * row + label.as_ref().map_or(0.0, |_| LABEL);
        content = content.push(label).extend(rows);
    }
    panel(content, 4.0, 160.0, height)
}

fn create_menu<'a>() -> MenuPanel<'a> {
    let glyph = container(icon(icon::MUSIC, 24.0)).center(48);
    let label = down![2; bold("Playlist", 16.0), sub("Create a playlist with songs", 14.0)];
    let content = across![12; glyph.style(fill(tint(0.1), 24.0)), label];
    let entry = button(content).padding(8).width(Fill);
    let entry = entry.style(theme::btn([0.0, 0.1, 0.1].map(tint), [TEXT; 3], 6.0));
    let create = Message::CreatePlaylist(String::new(), Vec::new());
    panel(layer_btn(entry, create, 6.0), 8.0, 367.0, 72.0)
}

fn release_sorts<'a>(app: &App) -> Vec<El<'a>> {
    let arrow = either(app.disc_old, icon::ARROW_UP, icon::ARROW_DOWN);
    let sorts = [("Release date", false), ("Name", true)].map(|(label, by_name)| {
        let on = app.disc_name == by_name;
        let select = task(move |a| {
            (a.menu, a.disc_old, a.disc_name) = (None, on && !a.disc_old, by_name);
            a.disc_load()
        });
        choice(label, None, on, arrow, select)
    });
    sorts.into()
}

fn playlist_sorts<'a>(app: &App) -> Vec<El<'a>> {
    const ADDED: u8 = 4;
    let saved = app.playlist_sort;
    let arrow = either(saved & SORT_DOWN != 0, icon::ARROW_DOWN, icon::ARROW_UP);
    let sorts = ORDER.iter().zip(0..).map(|(label, sort)| {
        let on = sort == saved & SORT_KEY;
        let next = match sort {
            0 => 0,
            _ if on => saved ^ SORT_DOWN,
            ADDED => ADDED | SORT_DOWN,
            _ => sort,
        };
        let select = act(move |a| (a.menu, a.playlist_sort) = (None, next));
        let mark = either(sort == 0, icon::CHECK, arrow);
        choice(label, None, on, mark, select)
    });
    sorts.collect()
}

fn view_menu<'a>(app: &App) -> MenuPanel<'a> {
    let (settings, list) = (&app.cfg.settings, ("List", icon::LIST, false));
    let (grid, compact) = (("Grid", icon::GRID, true), ("Compact", icon::COMPACT, true));
    let of_grid: (_, _, Change) = ([list, grid], settings.disc_grid, |s, on| s.disc_grid = on);
    let of_rows: (_, _, Change) = ([compact, list], settings.compact, |s, on| s.compact = on);
    let (sorts, (views, saved, change)) = match route_kind(app) {
        "discography" => (release_sorts(app), of_grid),
        "playlist" => (playlist_sorts(app), of_rows),
        _ => (Vec::new(), of_rows),
    };
    let views = views.map(|(label, glyph, view)| {
        let select = set(change, view);
        choice(label, Some(glyph), view == saved, icon::CHECK, select)
    });
    choices([("Sort by", sorts), ("View as", views.into())], ROW)
}

fn library_menu<'a>(app: &App) -> MenuPanel<'a> {
    let settings = &app.cfg.settings;
    let sorts = LIB_SORTS.iter().zip(0..).map(|(label, sort)| {
        let select = set(|s, sort| s.lib_sort = sort, sort);
        choice(label, None, sort == settings.lib_sort, icon::CHECK, select)
    });
    let views = LIB_VIEWS.iter().zip(0..).map(|(&glyph, view)| {
        let on = settings.lib_view == view;
        let color = either(on, ACCENT, SUB);
        let style = theme::btn([either(on, 0.1, 0.0), 0.1, 0.1].map(tint), [color; 3], 4.0);
        let select = set(|s, view| s.lib_view = view, view);
        let view = square(icon(glyph, 16.0).color(color).center(), 32.0, style, select);
        view.width(48).into()
    });
    let views = container(Row::with_children(views)).padding(4);
    let content = down![0; section_label("Sort by")].extend(sorts).extend([
        container(rule()).padding(padding::top(2).bottom(3)).into(),
        section_label("View as"),
        views.style(fill(ELEVATED, 4.0)).into(),
    ]);
    let rows = LIB_SORTS.len() as f32 + 1.0;
    panel(content, 4.0, 208.0, 2.0 * LABEL + rows * ROW + 6.0 + AROUND)
}

fn release_menu<'a>(shown: Discography) -> MenuPanel<'a> {
    let has_albums = |(group, _): &&(&str, &str)| has_group(shown.albums, group);
    let groups = GROUPS.iter().filter(has_albums);
    let rows = groups.map(|(group, label)| {
        let label = either(*group == "all", "All", label);
        let open = go("discography", &format!("{}:{group}", shown.id));
        choice(label, None, *group == shown.group, icon::CHECK, open)
    });
    choices([("", rows.collect())], ROW)
}

fn columns_menu<'a>(app: &App) -> MenuPanel<'a> {
    let (s, is_album) = (&app.cfg.settings, in_album(app));
    let has_dates = matches!(route_kind(app), "playlist" | "liked" | "songs");
    let check = |(_, label, on, change): (bool, _, bool, Change)| {
        let mark = container(on.then(|| icon(icon::CHECK, 12.0).color(BG))).center(16);
        let (color, background) = either(on, (ACCENT, ACCENT), (tint(0.9), CLEAR));
        let edge = border::rounded(2).width(f32::from(!on)).color(SUB);
        let style = container::Style::default().background(background);
        let mark = mark.style(move |_| style.border(edge));
        let label = txt(label, 14.0).color(color).width(Fill);
        entry(row![label, mark], set(change, !on), 48.0)
    };
    let album: Change = |s, on| s.hide_album = !on;
    let added: Change = |s, on| s.hide_added = !on;
    let album_plays: Change = |s, on| s.hide_plays = !on;
    let duration: Change = |s, on| s.hide_duration = !on;
    let rows: [(bool, &str, bool, Change); 6] = [
        (!is_album, "Album", !s.hide_album, album),
        (has_dates, "Date added", !s.hide_added, added),
        (is_album, "Plays", !s.hide_plays, album_plays),
        (true, "Rating", s.ratings, |s, on| s.ratings = on),
        (!is_album, "Plays", s.plays, |s, on| s.plays = on),
        (true, "Duration", !s.hide_duration, duration),
    ];
    let rows = rows.into_iter().filter(|(is_shown, ..)| *is_shown);
    choices([("Columns", rows.map(check).collect())], 48.0)
}

fn rating_menu<'a>(app: &App, song: &Song) -> MenuPanel<'a> {
    let rating = rating_of(app, song);
    let stars = (1..=5u8).map(|n| {
        let (color, rate) = (either(n <= rating, ACCENT, SUB), rate(song, rating, n));
        let star = icon(icon::STAR, 20.0).center();
        let star = square(star, 36.0, theme::link(color), rate.clone());
        layer_btn(star, rate, 18.0)
    });
    let stars = container(Row::with_children(stars)).padding(2);
    panel(stars, 4.0, 192.0, 48.0)
}

fn item(icon: impl Into<Option<char>>, label: impl Into<String>, message: Message) -> Option<Item> {
    Some(Item(icon.into(), label.into(), message, false))
}

fn opener(submenu: u8) -> Message {
    act(move |a| {
        let y = crate::app::cursor().1;
        let menu = a.menu.iter_mut().filter(|menu| menu.sub != submenu);
        menu.for_each(|menu| (menu.sub, menu.sub_y) = (submenu, y));
    })
}

fn submenu(glyph: char, label: &str, level: u8) -> Option<Item> {
    Some(Item(Some(glyph), label.into(), opener(level), true))
}

fn pin_item(app: &App, kind: &str, id: &str) -> Option<Item> {
    let route = format!("{kind}:{id}");
    let is_pinned = app.cfg.settings.pins.contains(&route);
    let flip = |s: &mut Settings, route: String| match s.pins.contains(&route) {
        true => s.pins.retain(|pin| *pin != route),
        false => s.pins.push(route),
    };
    let verb = either(is_pinned, "Unpin", "Pin");
    item(icon::PIN, format!("{verb} {kind}"), set(flip, route))
}

fn user_items(app: &App) -> Items {
    let url = app.session.as_ref().map(|s| s.server.url.clone());
    let url = url.unwrap_or_default();
    let account = task(move |a| {
        a.menu = None;
        let (command, args): (&str, &[&str]) = match std::env::consts::OS {
            "windows" => ("cmd", &["/c", "start", ""]),
            "macos" => ("open", &[]),
            _ => ("xdg-open", &[]),
        };
        let mut command = std::process::Command::new(command);
        match command.args(args).arg(&url).spawn() {
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => return a.toast(&format!("Could not open the browser. {error}")),
        }
        iced::Task::none()
    });
    let page = |label: &str, route: &str| item(None, label, Message::Nav(route.into()));
    let others = app.cfg.servers.iter();
    let others = others.filter(|s| app.cfg.active.as_ref() != Some(&s.id));
    let mut items = vec![
        item(icon::EXTERNAL, "Account", account),
        page("Profile", "profile"),
        page("Recents", "albums:recent"),
        page("Settings", "settings"),
    ];
    items.extend(others.map(|s| {
        let label = format!("Switch to {}", s.name);
        item(None, label, Message::UseServer(s.id.clone()))
    }));
    items.push(item(None, "Log out", Message::LogOut));
    items
}

fn song_ids(songs: Vec<Song>) -> Vec<Id> {
    songs.into_iter().map(|song| song.id).collect()
}

fn selected(action: impl Fn(Vec<Song>, Message) -> Message + Send + Sync + 'static) -> Message {
    task(move |a| {
        let is_song = |menu: &mut Menu| matches!(menu.kind, MenuKind::Song(..));
        let menu = a.menu.take_if(is_song).map(|menu| menu.kind);
        let Some(MenuKind::Song(songs, remove)) = menu else {
            return iced::Task::none();
        };
        let remove = remove.map_or(Message::Noop, |(_, remove)| remove);
        a.update(action(songs, remove))
    })
}

fn playlist_items(app: &App, menu: &Menu) -> Items {
    let (route, skip) = match &menu.kind {
        MenuKind::Album(album) => (Some(format!("album:{}", album.id)), ""),
        MenuKind::Playlist(p) => (Some(format!("playlist:{}", p.id)), &*p.id),
        _ => (None, ""),
    };
    let add = |playlist: Id| match &route {
        Some(route) => Message::AddPage(route.clone(), playlist),
        None => selected(move |songs, _| match &songs[..] {
            _ if !playlist.is_empty() => Message::AddToPlaylist(playlist.clone(), song_ids(songs)),
            [song] => Message::CreatePlaylist(song.title.to_string(), song_ids(songs)),
            _ => Message::CreatePlaylist(String::new(), song_ids(songs)),
        }),
    };
    let mut playlists = matching_playlists(app, &menu.find);
    playlists.retain(|p| app.edits(p) && &*p.id != skip);
    let mut items = vec![item(icon::PLUS, "New playlist", add(Id::from("")))];
    items.extend(playlists.first().map(|_| None));
    let playlists = playlists.into_iter();
    items.extend(playlists.map(|p| item(None, &*p.name, add(p.id.clone()))));
    items
}

fn sleep_items(app: &App) -> Items {
    let after = |seconds| task(move |a| a.sleep(seconds));
    let minutes = [5, 10, 15, 30, 45];
    let minutes = minutes.map(|n| item(None, format!("{n} minutes"), after(Some(n * 60))));
    let mut items = Vec::from(minutes);
    items.push(item(None, "1 hour", after(Some(3600))));
    items.push(item(None, "End of track", after(Some(0))));
    if let Some(end) = app.sleep {
        let label = end.map_or("Turn off timer".into(), |end| {
            let left = end.saturating_duration_since(std::time::Instant::now());
            format!("Turn off timer ({} min left)", left.as_secs().div_ceil(60))
        });
        items.extend([None, item(None, label, after(None))]);
    }
    items
}

fn song_items(app: &App, songs: &[Song], remove_label: Option<&str>) -> Items {
    let on = songs.iter().all(|s| app.is_starred(&s.id, s.starred));
    let (label, glyph) = match (on, app.route == "liked") {
        (false, _) => ("Add to Liked Songs", theme::fill::HEART),
        (_, true) => ("Remove from Liked Songs", theme::fill::HEART),
        _ => ("Remove from your Liked Songs", icon::SAVED),
    };
    let like = selected(move |songs, _| Message::Star(SONG, song_ids(songs), !on));
    let queue = |next| selected(move |songs, _| Message::Queue(songs, next));
    let mut items = vec![submenu(icon::PLUS, "Add to playlist", PLAYLISTS)];
    items.extend(remove_label.map(|label| item(icon::MINUS, label, selected(|_, remove| remove))));
    items.extend([
        item(glyph, label, like),
        item(icon::LISTPLUS, "Add to queue", queue(false)),
        item(icon::QUEUE, "Play next", queue(true)),
        submenu(icon::CLOCK, "Sleep timer", SLEEP),
    ]);
    let [song] = songs else { return items };
    let radio = Message::Radio(song.id.clone());
    items.extend([None, item(icon::RADIO, "Go to song radio", radio)]);
    let artist = ("artist", icon::USER, &song.artist_id);
    for (kind, glyph, id) in [artist, ("album", icon::ALBUM, &song.album_id)] {
        if !id.is_empty() && app.route != format!("{kind}:{id}") {
            items.push(item(glyph, format!("Go to {kind}"), go(kind, id)));
        }
    }
    let details = Message::Modal(song.id.clone(), SONG_DETAILS);
    items.extend([item(icon::INFO, "Show song details", details), None]);
    items.push(submenu(icon::STAR, "Rate", RATE));
    items
}

fn album_items(app: &App, album: &Album) -> Items {
    let saved = app.star_state(ALBUM, &album.id).unwrap_or(album.starred);
    let save = Message::Star(ALBUM, vec![album.id.clone()], !saved);
    let label = either(saved, "Remove from Your Library", "Add to Your Library");
    let save = item(either(saved, icon::SAVED, icon::SAVE), label, save);
    let queue = Message::PlayPage(format!("album:{}", album.id), 2);
    let mut items = vec![save, item(icon::LISTPLUS, "Add to queue", queue)];
    let artist = &album.artist_id;
    if !artist.is_empty() {
        let radio = Message::Radio(artist.clone());
        items.push(item(icon::RADIO, "Go to artist radio", radio));
    }
    if !artist.is_empty() && app.route != format!("artist:{artist}") {
        items.push(item(icon::USER, "Go to artist", go("artist", artist)));
    }
    items.extend([None, submenu(icon::PLUS, "Add to playlist", PLAYLISTS)]);
    items.push(pin_item(app, "album", &album.id));
    items
}

fn artist_items(app: &App, artist: &Artist) -> Items {
    let on = app.star_state(ARTIST, &artist.id).unwrap_or(artist.starred);
    let follow = Message::Star(ARTIST, vec![artist.id.clone()], !on);
    let label = either(on, "Unfollow", "Follow");
    let follow = item(either(on, icon::X, icon::USERPLUS), label, follow);
    let radio = Message::Radio(artist.id.clone());
    let radio = item(icon::RADIO, "Go to artist radio", radio);
    vec![follow, radio, pin_item(app, "artist", &artist.id)]
}

fn own_playlist_items(app: &App, playlist: &Playlist) -> Items {
    let queue = Message::PlayPage(format!("playlist:{}", playlist.id), 2);
    let mut items = vec![item(icon::LISTPLUS, "Add to queue", queue), None];
    if app.owns(playlist) {
        let dialog = |kind| Message::Modal(playlist.id.clone(), kind);
        let glyph = either(playlist.public, icon::LOCK, icon::GLOBE);
        let label = either(playlist.public, "Make private", "Make public");
        let (name, comment) = (playlist.name.clone(), playlist.comment.clone());
        let flip = Message::EditPlaylist(playlist.id.clone(), name, comment, !playlist.public);
        let create = Message::CreatePlaylist(String::new(), Vec::new());
        items.extend([
            item(icon::PENCIL, "Edit details", dialog(EDIT_PLAYLIST)),
            item(icon::MINUS, "Delete", dialog(DELETE_PLAYLIST)),
            None,
            item(icon::MUSIC, "Create playlist", create),
            None,
            item(glyph, label, flip),
        ]);
    }
    items.push(submenu(icon::PLUS, "Add to other playlist", PLAYLISTS));
    items.push(pin_item(app, "playlist", &playlist.id));
    items
}

fn item_list<'a>(menu: &'a Menu, level: u8, items: Items) -> MenuPanel<'a> {
    let is_user = matches!(menu.kind, MenuKind::User);
    let part = |on: bool| either(on, 28.0, 0.0);
    let signs = |Item(glyph, _, _, opens): &Item| part(*opens) + part(glyph.is_some());
    let label_width = |item: &Item| theme::width(&item.1, 14.0, Medium) + 37.0 + signs(item);
    let widths = items.iter().flatten().map(label_width);
    let least = either(is_user, 328.0, 250.0);
    let width = widths.fold(least, f32::max).min(360.0);
    let find = (level == PLAYLISTS).then(|| {
        let set_find = move |find: String| {
            act(move |a| a.menu.iter_mut().for_each(|m| m.find.clone_from(&find)))
        };
        let shades = [theme::MENU_HOVER; 2];
        let field = text_input("Find a playlist", &menu.find).on_submit(Message::Noop);
        let field = field.on_input(set_find).icon(theme::glass(16.0, 8.0));
        let field = field.style(theme::input(shades, shades, [0.0; 2], 4.0));
        container(field.size(14).padding([6, 8])).center_y(ROW)
    });
    let lines = items.iter().filter(|item| item.is_none()).count();
    let rows = items.len() - lines + usize::from(find.is_some());
    let height = rows as f32 * ROW + lines as f32 + AROUND;
    let height = either(level == MAIN, height, height.min(400.0));
    let rows = items.into_iter().map(|item| {
        let Some(item) = item else { return rule() };
        let room = width - 36.0 - signs(&item);
        let Item(glyph, label, message, opens) = item;
        let label = ell(label, room, 14.0, Medium).width(Fill);
        let sign = glyph.map(|glyph| match glyph {
            theme::fill::HEART => liked_art(16.0),
            icon::SAVED | icon::X => icon(glyph, 16.0).color(ACCENT).into(),
            _ => icon(glyph, 16.0).into(),
        });
        let (first, last) = if is_user { (None, sign) } else { (sign, None) };
        let arrow = opens.then(|| icon(icon::PLAY, 12.0));
        let enter = either(opens, message.clone(), opener(MAIN));
        let entry = entry(row![first, label, last, arrow], message, ROW);
        match level {
            MAIN => mouse_area(entry).on_enter(enter).into(),
            _ => entry,
        }
    });
    let list = scroll(Column::with_children(rows));
    panel(down![0; find, list], 4.0, width, height)
}

pub fn menu<'a>(app: &'a App, menu: &'a Menu, level: u8) -> MenuPanel<'a> {
    let items = match &menu.kind {
        MenuKind::Create => return create_menu(),
        MenuKind::View => return view_menu(app),
        MenuKind::LibSort => return library_menu(app),
        MenuKind::Disc => {
            let none = || panel(Space::new(), 4.0, 0.0, 0.0);
            return Discography::of(app).map_or_else(none, release_menu);
        }
        MenuKind::Columns => return columns_menu(app),
        MenuKind::Song(s, _) if level == RATE && s.len() == 1 => return rating_menu(app, &s[0]),
        MenuKind::User => user_items(app),
        _ if level == PLAYLISTS => playlist_items(app, menu),
        MenuKind::Song(..) if level == SLEEP => sleep_items(app),
        MenuKind::Song(songs, remove) => song_items(app, songs, remove.as_ref().map(|r| r.0)),
        MenuKind::Album(album) => album_items(app, album),
        MenuKind::Artist(artist) => artist_items(app, artist),
        MenuKind::Playlist(playlist) => own_playlist_items(app, playlist),
    };
    item_list(menu, level, items)
}
