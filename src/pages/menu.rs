use iced::widget::column;

use super::*;

const ROW: f32 = 40.0;
const LABEL: f32 = 42.0;
const AROUND: f32 = 8.0;
const MAIN: u8 = 0;
const PLAYLISTS: u8 = 1;
const RATE: u8 = 2;
const SLEEP: u8 = 3;

pub struct MenuPanel<'a> {
    pub content: El<'a>,
    pub width: f32,
    pub height: f32,
}

struct MenuItem<'a> {
    icon: Option<El<'a>>,
    label: String,
    message: Message,
    opens: bool,
}

type Items<'a> = Vec<Option<MenuItem<'a>>>;

fn panel<'a>(content: impl Into<El<'a>>, radius: f32, width: f32, height: f32) -> MenuPanel<'a> {
    let content = container(content).padding(4).width(width).height(height);
    let content = content.style(fill(theme::MENU, radius)).into();
    MenuPanel {
        content,
        width,
        height,
    }
}

fn entry<'a>(content: Row<'a, Message>, message: Message, height: f32) -> El<'a> {
    let shades = [CLEAR, theme::MENU_HOVER, theme::MENU_HOVER];
    let content = container(content.spacing(12).align_y(Center));
    let entry = button(content.center_y(Fill)).padding([0, 12]);
    let entry = entry.style(theme::btn(shades, [tint(0.9); 3], 2.0));
    focus_btn(entry.width(Fill).height(height), message, 2.0, Some(LAYER))
}

fn section_label<'a>(label: &'a str) -> El<'a> {
    let around = Padding::new(12.0).top(13);
    let label = container(bold(label, 12.0).color(tint(0.7)));
    label.padding(around).height(LABEL).into()
}

fn choice<'a>(label: &'a str, glyph: Option<char>, on: bool, mark: char, pick: Message) -> El<'a> {
    let color = either(on, ACCENT, tint(0.9));
    let glyph = glyph.map(|glyph| icon(glyph, 16.0).color(color));
    let mark = on.then(|| icon(mark, 16.0).color(color));
    let label = txt(label, 14.0).color(color).width(Fill);
    entry(row![glyph, label, mark], pick, ROW)
}

fn opener(submenu: u8) -> Message {
    act(move |a| {
        let y = crate::app::cursor().1;
        let menu = a.menu.iter_mut().filter(|menu| menu.sub != submenu);
        menu.for_each(|menu| (menu.sub, menu.sub_y) = (submenu, y));
    })
}

fn create_menu<'a>() -> MenuPanel<'a> {
    let glyph = container(icon(icon::MUSIC, 24.0)).center(48);
    let hint = sub("Create a playlist with songs", 14.0);
    let label = column![bold("Playlist", 16.0), hint].spacing(2);
    let content = row![glyph.style(fill(tint(0.1), 24.0)), label].spacing(12);
    let shades = [0.0, 0.1, 0.1].map(tint);
    let entry = button(content.align_y(Center)).padding(8).width(Fill);
    let entry = entry.style(theme::btn(shades, [TEXT; 3], 6.0));
    let create = Message::PlNew(String::new(), Vec::new());
    panel(focus_btn(entry, create, 6.0, Some(LAYER)), 8.0, 367.0, 72.0)
}

fn discography_view_menu<'a>(app: &App) -> MenuPanel<'a> {
    let arrow = either(app.disc_old, icon::ARROW_UP, icon::ARROW_DOWN);
    let sort = |label, by_name: bool| {
        let on = app.disc_name == by_name;
        let select = task(move |a| {
            (a.menu, a.disc_old, a.disc_name) = (None, on && !a.disc_old, by_name);
            a.disc_load()
        });
        choice(label, None, on, arrow, select)
    };
    let view = |label, glyph, grid: bool| {
        let on = app.cfg.settings.disc_grid == grid;
        let select = set(|s, grid| s.disc_grid = grid, grid);
        choice(label, Some(glyph), on, icon::CHECK, select)
    };
    let content = column![
        section_label("Sort by"),
        sort("Release date", false),
        sort("Name", true),
        section_label("View as"),
        view("List", icon::LIST, false),
        view("Grid", icon::GRID, true),
    ];
    panel(content, 4.0, 160.0, 2.0 * LABEL + 4.0 * ROW + AROUND)
}

fn track_view_menu<'a>(app: &App) -> MenuPanel<'a> {
    const ADDED: u8 = 4;
    let saved = app.pl_sort;
    let sorts = app.route.starts_with("playlist:").then(|| {
        let down = saved & SORT_DOWN != 0;
        let arrow = either(down, icon::ARROW_DOWN, icon::ARROW_UP);
        let sorts = ORDER.iter().zip(0..).map(|(label, sort)| {
            let on = sort == saved & SORT_KEY;
            let next = match sort {
                0 => 0,
                _ if on => saved ^ SORT_DOWN,
                ADDED => ADDED | SORT_DOWN,
                _ => sort,
            };
            let mark = if sort == 0 { icon::CHECK } else { arrow };
            let select = act(move |a| (a.menu, a.pl_sort) = (None, next));
            choice(label, None, on, mark, select)
        });
        column![section_label("Sort by")].extend(sorts)
    });
    let view = |label, glyph, compact: bool| {
        let on = app.cfg.settings.compact == compact;
        let select = set(|s, compact| s.compact = compact, compact);
        choice(label, Some(glyph), on, icon::CHECK, select)
    };
    let sorts_height = match sorts {
        Some(_) => LABEL + ORDER.len() as f32 * ROW,
        None => 0.0,
    };
    let content = column![
        sorts,
        section_label("View as"),
        view("Compact", icon::COMPACT, true),
        view("List", icon::LIST, false)
    ];
    panel(
        content,
        4.0,
        160.0,
        sorts_height + LABEL + 2.0 * ROW + AROUND,
    )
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
        let shades = [either(on, 0.1, 0.0), 0.1, 0.1].map(tint);
        let view_btn = button(icon(glyph, 16.0).color(color).center());
        let view_btn = view_btn.style(theme::btn(shades, [color; 3], 4.0));
        let select = set(|s, view| s.lib_view = view, view);
        view_btn.width(48).height(32).on_press(select).into()
    });
    let views = container(Row::with_children(views)).padding(4);
    let content = column![section_label("Sort by")].extend(sorts);
    let content = content.extend([
        container(rule()).padding(padding::top(2).bottom(3)).into(),
        section_label("View as"),
        views.style(fill(ELEVATED, 4.0)).into(),
    ]);
    let sorts_height = LABEL + LIB_SORTS.len() as f32 * ROW;
    panel(
        content,
        4.0,
        208.0,
        sorts_height + 6.0 + LABEL + ROW + AROUND,
    )
}

fn release_menu<'a>(app: &App) -> MenuPanel<'a> {
    let Some(discography) = Discography::of(app) else {
        return panel(Space::new(), 4.0, 0.0, 0.0);
    };
    let albums = discography.albums;
    let groups = GROUPS.iter().filter(|(group, _)| has_group(albums, group));
    let rows = groups.map(|(group, label)| {
        let label = either(*group == "all", "All", label);
        let open = go("discography", &format!("{}:{group}", discography.id));
        choice(label, None, *group == discography.group, icon::CHECK, open)
    });
    let rows: Vec<El> = rows.collect();
    let height = rows.len() as f32 * ROW + AROUND;
    panel(Column::from_vec(rows), 4.0, 160.0, height)
}

fn columns_menu<'a>(app: &App) -> MenuPanel<'a> {
    const CHECK_ROW: f32 = 48.0;
    let settings = &app.cfg.settings;
    let is_album = in_album(app);
    let has_dates = matches!(route_kind(app), "playlist" | "liked" | "songs");
    let check = |label, on: bool, change: fn(&mut Settings, bool)| {
        let mark = container(on.then(|| icon(icon::CHECK, 12.0).color(BG))).center(16);
        let (color, background) = either(on, (ACCENT, ACCENT), (tint(0.9), Color::TRANSPARENT));
        let edge = border::rounded(2).width(f32::from(!on)).color(SUB);
        let style = container::Style::default().background(background);
        let mark = mark.style(move |_| style.border(edge));
        let label = txt(label, 14.0).color(color).width(Fill);
        entry(row![label, mark], set(change, !on), CHECK_ROW)
    };
    type Change = fn(&mut Settings, bool);
    let rows: [(bool, &str, bool, Change); 6] = [
        (!is_album, "Album", !settings.hide_album, |s, on| {
            s.hide_album = !on
        }),
        (has_dates, "Date added", !settings.hide_added, |s, on| {
            s.hide_added = !on
        }),
        (is_album, "Plays", !settings.hide_plays, |s, on| {
            s.hide_plays = !on
        }),
        (true, "Rating", settings.ratings, |s, on| s.ratings = on),
        (!is_album, "Plays", settings.plays, |s, on| s.plays = on),
        (true, "Duration", !settings.hide_duration, |s, on| {
            s.hide_duration = !on
        }),
    ];
    let rows = rows.into_iter().filter(|(is_shown, ..)| *is_shown);
    let rows = rows.map(|(_, label, on, change)| check(label, on, change));
    let rows: Vec<_> = rows.collect();
    let height = LABEL + CHECK_ROW * rows.len() as f32 + AROUND;
    let content = column![section_label("Columns")].extend(rows);
    panel(content, 4.0, 160.0, height)
}

fn rating_menu<'a>(app: &App, song: &Song) -> MenuPanel<'a> {
    let rating = rating_of(app, song);
    let stars = (1..=5u8).map(|n| {
        let star = theme::square(icon(icon::STAR, 20.0).center(), 36.0);
        let star = star.style(theme::link(either(n <= rating, ACCENT, SUB)));
        focus_btn(star, rate(song, rating, n), 18.0, Some(LAYER))
    });
    let stars = container(Row::with_children(stars)).padding(2);
    panel(stars, 4.0, 192.0, 48.0)
}

fn item<'a>(
    glyph: impl Into<Option<char>>,
    label: impl Into<String>,
    message: Message,
) -> Option<MenuItem<'a>> {
    let glyph = glyph.into().map(|glyph| {
        let is_set = matches!(glyph, icon::SAVED | icon::X);
        icon(glyph, 16.0).color_maybe(is_set.then_some(ACCENT))
    });
    Some(MenuItem {
        icon: glyph.map(Into::into),
        label: label.into(),
        message,
        opens: false,
    })
}

fn submenu<'a>(glyph: char, label: &str, level: u8) -> Option<MenuItem<'a>> {
    Some(MenuItem {
        icon: Some(icon(glyph, 16.0).into()),
        label: label.into(),
        message: opener(level),
        opens: true,
    })
}

fn queue_item<'a>(route: String) -> Option<MenuItem<'a>> {
    item(icon::LISTPLUS, "Add to queue", Message::PlayCtx(route, 2))
}

fn pin_item<'a>(app: &App, kind: &str, id: &str) -> Option<MenuItem<'a>> {
    let route = format!("{kind}:{id}");
    let is_pinned = app.cfg.settings.pins.contains(&route);
    let verb = if is_pinned { "Unpin" } else { "Pin" };
    let flip = |s: &mut Settings, route: String| match s.pins.contains(&route) {
        true => s.pins.retain(|pin| *pin != route),
        false => s.pins.push(route),
    };
    item(icon::PIN, format!("{verb} {kind}"), set(flip, route))
}

fn open_website(url: &str) -> std::io::Result<()> {
    let (command, args): (&str, &[&str]) = match std::env::consts::OS {
        "windows" => ("cmd", &["/c", "start", ""]),
        "macos" => ("open", &[]),
        _ => ("xdg-open", &[]),
    };
    let mut command = std::process::Command::new(command);
    let mut child = command.args(args).arg(url).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn user_items(app: &App) -> Items<'_> {
    let url = app.session.as_ref().map(|s| s.server.url.clone());
    let url = url.unwrap_or_default();
    let account = task(move |a| {
        a.menu = None;
        match open_website(&url) {
            Ok(()) => iced::Task::none(),
            Err(error) => a.toast(&format!("Could not open the browser. {error}")),
        }
    });
    let mut items = vec![
        item(icon::EXTERNAL, "Account", account),
        item(None, "Profile", Message::Nav("profile".into())),
        item(None, "Recents", Message::Nav("albums:recent".into())),
        item(None, "Settings", Message::Nav("settings".into())),
    ];
    let servers = app.cfg.servers.iter();
    let others = servers.filter(|s| app.cfg.active.as_ref() != Some(&s.id));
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
        let Some(Menu {
            kind: MenuKind::Song(songs, remove),
            ..
        }) = a.menu.take_if(is_song)
        else {
            return iced::Task::none();
        };
        let remove = remove.map_or(Message::Noop, |(_, remove)| remove);
        a.update(action(songs, remove))
    })
}

fn playlist_items<'a>(app: &App, menu: &Menu) -> Items<'a> {
    let (route, skip) = match &menu.kind {
        MenuKind::Album(album) => (format!("album:{}", album.id), ""),
        MenuKind::Playlist(playlist) => (format!("playlist:{}", playlist.id), &*playlist.id),
        _ => (String::new(), ""),
    };
    let is_song = matches!(menu.kind, MenuKind::Song(..));
    let add = |playlist: Id| match is_song {
        true => selected(move |songs, _| {
            if !playlist.is_empty() {
                return Message::PlAdd(playlist.clone(), song_ids(songs));
            }
            let name = match &songs[..] {
                [song] => song.title.to_string(),
                _ => String::new(),
            };
            Message::PlNew(name, song_ids(songs))
        }),
        false => Message::AddCtx(route.clone(), playlist),
    };
    let playlists = matching_playlists(app, &menu.find);
    let playlists = playlists.filter(|p| app.edits(p) && &*p.id != skip);
    let mut items = vec![item(icon::PLUS, "New playlist", add(Id::from(""))), None];
    items.extend(playlists.map(|p| item(None, &*p.name, add(p.id.clone()))));
    items.truncate(if items.len() > 2 { items.len() } else { 1 });
    items
}

fn sleep_items<'a>(app: &App) -> Items<'a> {
    let after = |seconds| task(move |a| a.sleep(seconds));
    let minutes = [5, 10, 15, 30, 45];
    let minutes = minutes.map(|n| item(None, format!("{n} minutes"), after(Some(n * 60))));
    let mut items = Vec::from(minutes);
    items.push(item(None, "1 hour", after(Some(3600))));
    items.push(item(None, "End of track", after(Some(0))));
    if let Some(end) = app.sleep {
        let label = match end {
            Some(end) => {
                let left = end.saturating_duration_since(std::time::Instant::now());
                format!("Turn off timer ({} min left)", left.as_secs().div_ceil(60))
            }
            None => "Turn off timer".into(),
        };
        items.extend([None, item(None, label, after(None))]);
    }
    items
}

fn song_items<'a>(app: &App, songs: &[Song], remove_label: Option<&str>) -> Items<'a> {
    let on = songs.iter().all(|s| app.is_starred(&s.id, s.starred));
    let in_liked = app.route == "liked";
    let label = match (on, in_liked) {
        (false, _) => "Add to Liked Songs",
        (true, true) => "Remove from Liked Songs",
        (true, false) => "Remove from your Liked Songs",
    };
    let glyph = match on && !in_liked {
        true => icon(icon::SAVED, 16.0).color(ACCENT).into(),
        false => liked_art(16.0),
    };
    let like = MenuItem {
        icon: Some(glyph),
        label: label.into(),
        message: selected(move |songs, _| Message::Star(SONG, song_ids(songs), !on)),
        opens: false,
    };
    let queue = |next| selected(move |songs, _| Message::Queue(songs, next));
    let mut items = vec![submenu(icon::PLUS, "Add to playlist", PLAYLISTS)];
    items.extend(remove_label.map(|label| item(icon::MINUS, label, selected(|_, remove| remove))));
    items.extend([
        Some(like),
        item(icon::LISTPLUS, "Add to queue", queue(false)),
        item(icon::QUEUE, "Play next", queue(true)),
        submenu(icon::CLOCK, "Sleep timer", SLEEP),
    ]);
    let [song] = songs else {
        return items;
    };
    let radio = Message::Radio(song.id.clone());
    items.extend([None, item(icon::RADIO, "Go to song radio", radio)]);
    let links = [
        ("artist", icon::USER, &song.artist_id),
        ("album", icon::ALBUM, &song.album_id),
    ];
    for (kind, glyph, id) in links {
        if !id.is_empty() && app.route != format!("{kind}:{id}") {
            items.push(item(glyph, format!("Go to {kind}"), go(kind, id)));
        }
    }
    let details = Message::Modal(song.id.clone(), SONG_DETAILS);
    items.extend([
        item(icon::INFO, "Show song details", details),
        None,
        submenu(icon::STAR, "Rate", RATE),
    ]);
    items
}

fn album_items<'a>(app: &App, album: &Album) -> Items<'a> {
    let saved = app.star_state(ALBUM, &album.id).unwrap_or(album.starred);
    let save = Message::Star(ALBUM, vec![album.id.clone()], !saved);
    let label = either(saved, "Remove from Your Library", "Add to Your Library");
    let save = item(either(saved, icon::SAVED, icon::SAVE), label, save);
    let mut items = vec![save, queue_item(format!("album:{}", album.id))];
    let artist = &album.artist_id;
    if !artist.is_empty() {
        let radio = Message::Radio(artist.clone());
        items.push(item(icon::RADIO, "Go to artist radio", radio));
        if app.route != format!("artist:{artist}") {
            items.push(item(icon::USER, "Go to artist", go("artist", artist)));
        }
    }
    items.extend([
        None,
        submenu(icon::PLUS, "Add to playlist", PLAYLISTS),
        pin_item(app, "album", &album.id),
    ]);
    items
}

fn artist_items<'a>(app: &App, artist: &Artist) -> Items<'a> {
    let on = app.star_state(ARTIST, &artist.id).unwrap_or(artist.starred);
    let follow = Message::Star(ARTIST, vec![artist.id.clone()], !on);
    let label = either(on, "Unfollow", "Follow");
    let follow = item(either(on, icon::X, icon::USERPLUS), label, follow);
    let radio = Message::Radio(artist.id.clone());
    let radio = item(icon::RADIO, "Go to artist radio", radio);
    vec![follow, radio, pin_item(app, "artist", &artist.id)]
}

fn own_playlist_items<'a>(app: &App, playlist: &Playlist) -> Items<'a> {
    let mut items = vec![queue_item(format!("playlist:{}", playlist.id)), None];
    if app.owns(playlist) {
        let dialog = |kind| Message::Modal(playlist.id.clone(), kind);
        let glyph = either(playlist.public, icon::LOCK, icon::GLOBE);
        let label = either(playlist.public, "Make private", "Make public");
        let (name, comment) = (playlist.name.clone(), playlist.comment.clone());
        let flip = Message::Edit(playlist.id.clone(), name, comment, !playlist.public);
        let create = Message::PlNew(String::new(), Vec::new());
        items.extend([
            item(icon::PENCIL, "Edit details", dialog(EDIT_PLAYLIST)),
            item(icon::MINUS, "Delete", dialog(DELETE_PLAYLIST)),
            None,
            item(icon::MUSIC, "Create playlist", create),
            None,
            item(glyph, label, flip),
        ]);
    }
    items.extend([
        submenu(icon::PLUS, "Add to other playlist", PLAYLISTS),
        pin_item(app, "playlist", &playlist.id),
    ]);
    items
}

fn find_playlist(menu: &Menu) -> El<'_> {
    let set_find = |find: String| {
        act(move |a| {
            let menu = a.menu.iter_mut();
            menu.for_each(|menu| menu.find.clone_from(&find));
        })
    };
    let shades = [theme::MENU_HOVER; 2];
    let field = text_input("Find a playlist", &menu.find)
        .on_submit(Message::Noop)
        .on_input(set_find)
        .icon(theme::glass(16.0, 8.0))
        .style(theme::input(shades, shades, [0.0; 2], 4.0))
        .size(14)
        .padding([6, 8]);
    container(field).center_y(ROW).into()
}

fn item_list<'a>(menu: &'a Menu, level: u8, items: Items<'a>) -> MenuPanel<'a> {
    let is_user = matches!(menu.kind, MenuKind::User);
    let part = |on: bool| either(on, 28.0, 0.0);
    let signs = |item: &MenuItem| part(item.opens) + part(item.icon.is_some());
    let shown = items.iter().flatten();
    let widths = shown.map(|item| theme::width(&item.label, 14.0, Medium) + 37.0 + signs(item));
    let least = if is_user { 328.0 } else { 250.0 };
    let width = widths.fold(least, f32::max).min(360.0);
    let find = (level == PLAYLISTS).then(|| find_playlist(menu));
    let lines = items.iter().filter(|item| item.is_none()).count();
    let rows = items.len() - lines + usize::from(find.is_some());
    let height = rows as f32 * ROW + lines as f32 + AROUND;
    let height = either(level == MAIN, height, height.min(400.0));
    let rows = items.into_iter().map(|item| {
        let Some(item) = item else { return rule() };
        let room = width - 36.0 - signs(&item);
        let label = ell(item.label, room, 14.0, Medium).width(Fill);
        let content = if is_user {
            row![label, item.icon]
        } else {
            row![item.icon, label]
        };
        let arrow = item.opens.then(|| icon(icon::PLAY, 12.0));
        let enter = either(item.opens, item.message.clone(), opener(MAIN));
        let entry = entry(content.push(arrow), item.message, ROW);
        match level {
            MAIN => mouse_area(entry).on_enter(enter).into(),
            _ => entry,
        }
    });
    let list = scroll(Column::with_children(rows));
    panel(column![find, list], 4.0, width, height)
}

pub fn menu<'a>(app: &'a App, menu: &'a Menu, level: u8) -> MenuPanel<'a> {
    let items = match &menu.kind {
        MenuKind::Create => return create_menu(),
        MenuKind::View if app.route.starts_with("discography:") => {
            return discography_view_menu(app);
        }
        MenuKind::View => return track_view_menu(app),
        MenuKind::LibSort => return library_menu(app),
        MenuKind::Disc => return release_menu(app),
        MenuKind::Columns => return columns_menu(app),
        MenuKind::Song(songs, _) if level == RATE && songs.len() == 1 => {
            return rating_menu(app, &songs[0]);
        }
        MenuKind::User => user_items(app),
        _ if level == PLAYLISTS => playlist_items(app, menu),
        MenuKind::Song(..) if level == SLEEP => sleep_items(app),
        MenuKind::Song(songs, remove) => {
            let remove_label = remove.as_ref().map(|(label, _)| *label);
            song_items(app, songs, remove_label)
        }
        MenuKind::Album(album) => album_items(app, album),
        MenuKind::Artist(artist) => artist_items(app, artist),
        MenuKind::Playlist(playlist) => own_playlist_items(app, playlist),
    };
    item_list(menu, level, items)
}
