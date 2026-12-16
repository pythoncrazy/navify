use iced::widget::text::{Rich, Span};

use iced::widget::column;

use super::*;
use crate::pages::Found;

pub const EDIT_PLAYLIST: u8 = 1;
pub const DELETE_PLAYLIST: u8 = 2;
pub const SHORTCUTS: u8 = 3;
pub const REPLACE_QUEUE: u8 = 4;
pub const SONG_DETAILS: u8 = 5;
pub const ARTIST_DETAILS: u8 = 6;
pub const ADD_DUPLICATES: u8 = 7;
pub const QUICK_SEARCH: u8 = 8;

pub(super) fn modal<'a>(app: &'a App, id: &str, kind: u8) -> El<'a> {
    match kind {
        SHORTCUTS => shortcuts(app),
        SONG_DETAILS => song_details(app, id),
        ARTIST_DETAILS => artist_details(app, id),
        QUICK_SEARCH => quick_search(app),
        DELETE_PLAYLIST | REPLACE_QUEUE | ADD_DUPLICATES => confirm(app, id, kind),
        _ => edit_playlist(app, id),
    }
}

fn close(button: Button<'_, Message>) -> El<'_> {
    let close = Message::MenuClose;
    let button = button.on_press(close.clone());
    focusable(button, Some(close), 16.0, Some(LAYER))
}

fn close_btn<'a>(size: f32) -> El<'a> {
    close(tool_btn(icon(icon::X, size), Message::MenuClose))
}

fn action<'a>(
    label: &'static str,
    background: [Color; 3],
    color: Color,
    padding: u16,
    message: Option<Message>,
) -> El<'a> {
    let button = button(bold(label, 16.0)).padding([14, padding]);
    let button = button.style(theme::solid(background, color));
    focusable(
        button.on_press_maybe(message.clone()),
        message,
        500.0,
        Some(LAYER),
    )
}

fn quick_row<'a>(app: &'a App, found: Found<'a>, chosen: bool) -> El<'a> {
    const WIDTH: f32 = 675.0 - 17.0 - 40.0 - 16.0 - 100.0;
    let color = if found.live { ACCENT } else { TEXT };
    let name = ell(found.name, WIDTH, 16.0, Medium).color(color);
    let by = (!found.by.is_empty()).then(|| ell(found.by, WIDTH, 14.0, Normal).color(SUB));
    let kind = ["Artist", "Album", "Track", "Playlist"][found.kind];
    let line = row![
        cover(app, found.cover, 40.0, found.kind == ARTIST),
        column![name, by].width(Fill),
        tag(txt(kind, 14.0), [4, 8])
    ];
    let line = line.spacing(16).align_y(Center).height(Fill);
    let shades = [if chosen { 0.1 } else { 0.0 }, 0.1, 0.1];
    let open = found.open;
    button(line)
        .padding([0, 17])
        .width(675)
        .height(64)
        .style(theme::btn(shades.map(tint), [TEXT; 3], 4.0))
        .on_press(task(move |a| close_and(a, Some(open.clone()))))
        .into()
}

fn close_and(app: &mut App, message: Option<Message>) -> iced::Task<Message> {
    let close = app.update(Message::MenuClose);
    close.chain(iced::Task::batch(message.map(|m| app.update(m))))
}

fn quick_search(app: &App) -> El<'_> {
    let rows = pages::quick(app);
    let chosen = rows.get(app.quick_at);
    let chosen = chosen.map(|found| (found.open.clone(), found.play.clone()));
    let submit = task(move |a| {
        let keys = iced::keyboard::Modifiers::from_bits_truncate(MODS.load(Relaxed));
        let chosen = chosen.clone();
        close_and(
            a,
            chosen.map(|(open, play)| if keys.shift() { play } else { open }),
        )
    });
    let style = |theme: &_, status| text_input::Style {
        value: BG,
        icon: BG,
        placeholder: color!(0x6a6a6a),
        selection: BG.scale_alpha(0.2),
        ..theme::input([TEXT; 2], [CLEAR; 2], [0.0; 2], 24.0)(theme, status)
    };
    let find = app.quick.as_deref().unwrap_or("");
    let field = text_input("What do you want to play?", find)
        .id(LAYER)
        .on_input(|text| task(move |a| a.type_search(text.clone(), 2, false)))
        .on_submit(submit)
        .style(style)
        .icon(theme::glass(24.0, 12.0))
        .font(theme::figtree(Medium))
        .size(16)
        .line_height(theme::line_height(22.0))
        .padding(13);
    let hint = |keys: &[&str], label: &'static str| {
        let keys = keys.iter().map(|k| keycaps(k, 12.0, SUB).into());
        let keys = Row::with_children(keys).spacing(4);
        let label = txt(label, 12.0).color(SUB);
        row![keys, label].spacing(4).align_y(Center)
    };
    let hints = row![
        hint(&["\u{2191}", "\u{2193}"], "Navigate"),
        container(hint(&["Enter"], "Open")).center_x(Fill),
        hint(&["Shift", "Enter"], "Play"),
    ];
    let rows = rows.into_iter().enumerate();
    let rows = rows.map(|(n, found)| quick_row(app, found, n == app.quick_at));
    let list = scroll(Column::with_children(rows).width(706)).id("quick list");
    let head = column![field, container(hints).padding([0, 16])].spacing(16);
    let head = container(head).padding(padding::right(16));
    let body = column![head, list.height(Fill)].spacing(16);
    let body = container(body.padding(padding::top(16).left(16))).width(722);
    let body = body.height((app.view_size().1 - 64.0).min(800.0));
    body.style(fill(color!(0x181818), 8.0)).into()
}

fn shortcuts(app: &App) -> El<'_> {
    let keys = |id: &str| match key_label(app.binding(id)) {
        keys if keys.is_empty() => keycaps("Not set", 16.0, TEXT),
        keys => keycaps(&keys, 16.0, TEXT),
    };
    let line = |&(id, label, ..): &crate::app::KeyAction| {
        let line = row![txt(label, 16.0).width(Fill), keys(id)];
        line.align_y(Center).height(32).into()
    };
    let mut actions = crate::app::KEYS.iter();
    let groups = crate::app::KEY_GROUPS.iter().map(|&(name, count)| {
        let lines = Column::with_children(actions.by_ref().take(count).map(line));
        let group = column![bold(name, 24.0), lines.spacing(16)];
        group.spacing(16).into()
    });
    let list = Column::with_children(groups).spacing(24);
    let list = scroll(list.padding(padding::right(16))).height(Fill);
    let list = container(list).padding(Padding::new(24.0).top(22));
    let title = row![bold("Keyboard Shortcuts", 32.0)];
    let hint = row![
        txt("Press", 16.0),
        keys("shortcuts"),
        txt("to open or close this dialog.", 16.0)
    ];
    let hint = hint.spacing(6).align_y(Center);
    let head = column![title.align_y(Center).height(42), hint].spacing(12);
    let head = container(head).padding(Padding::new(24.0).top(23).bottom(18));
    let close = container(close_btn(32.0)).align_right(Fill);
    let close = close.padding(padding::top(16).right(17));
    let body = stack![column![head, pages::rule(), list], close];
    let body = container(body).width(500);
    let body = body.height((app.view_size().1 - 218.0).max(300.0));
    body.style(fill(ELEVATED, 4.0)).into()
}

fn artist_details<'a>(app: &'a App, id: &str) -> El<'a> {
    const PHOTO_HEIGHT: f32 = 432.0;
    let Some((artist, _)) = app.data::<(Artist, Vec<Album>)>(&format!("artist:{id}")) else {
        return Space::new().into();
    };
    let info = app.data::<Info>(&format!("info:{id}"));
    let biography = info.map_or(String::new(), |i| pages::plain(&i.biography));
    let photo = format!("b18:{}", app.artist_cover(id));
    let photo = app.covers.get(&photo, 640).map(|handle| {
        let photo = image(handle).width(Fill).height(PHOTO_HEIGHT);
        let photo = photo.border_radius(border::Radius::new(8.0).bottom(0.0));
        photo.content_fit(ContentFit::Fill)
    });
    let shades = [0.7, 0.8, 0.7].map(|alpha| BG.scale_alpha(alpha));
    let x = theme::square(icon(icon::X, 16.0).center(), 32.0);
    let x = close(x.style(theme::solid(shades, TEXT)));
    let top = stack![
        container(photo).width(Fill).height(PHOTO_HEIGHT),
        container(x).align_right(Fill).padding(16)
    ];
    let counts = [
        (artist.album_count, "Albums"),
        (artist.song_count, "Songs"),
        (artist.play_count, "Plays"),
    ];
    let counts = counts.into_iter().filter(|(count, _)| *count > 0);
    let counts = counts.map(|(count, label)| {
        let count = bold(fmt_n(count as usize), 32.0);
        column![count, sub(label, 14.0)].into()
    });
    let counts = Column::with_children(counts).spacing(40).width(180);
    let body = row![counts, sub(biography, 16.0).width(Fill)].padding(40);
    let body = container(scroll(column![top, body])).width(768);
    let body = body.height(app.view_size().1 * 0.7);
    body.style(fill(theme::PANEL, 8.0)).into()
}

fn song_field(app: &App, id: &str, song: &serde_json::Value, key: &str) -> Option<String> {
    let value = song.get(key)?;
    let content = match key {
        "size" => format!("{:.1} MB", value.as_f64()? / 1e6),
        "duration" => fmt_dur(value.as_f64()? as f32),
        "created" | "played" => pages::date(value.as_str()?, false),
        "playCount" => {
            let local = app.plays.get(id).copied().unwrap_or(0);
            fmt_n(u64::from(local).max(value.as_u64()?) as usize)
        }
        "displayAlbumArtist" if song.get("displayArtist") == Some(value) => return None,
        _ => value
            .as_str()
            .map_or_else(|| value.to_string(), String::from),
    };
    let unit = match key {
        "bitRate" => " kbps",
        "samplingRate" => " Hz",
        "bitDepth" => " bits",
        "trackGain" | "albumGain" => " dB",
        _ => "",
    };
    (!content.is_empty() && content != "0").then(|| content + unit)
}

fn song_details<'a>(app: &'a App, id: &str) -> El<'a> {
    const GROUPS: [(&str, &str); 5] = [
        (
            "Artist",
            "Artist displayArtist,Album artist displayAlbumArtist",
        ),
        ("Composition & Lyrics", "Composer displayComposer"),
        (
            "Your listening",
            "Plays playCount,Last played played,Added created",
        ),
        (
            "Song",
            "Album album,Genre genre,Year year,Disc discNumber,Track track,\
            Duration duration,BPM bpm,Comment comment",
        ),
        (
            "File",
            "Format suffix,Bit rate bitRate,Sample rate samplingRate,Bit depth bitDepth,\
            Channels channelCount,Size size,Track gain trackGain,Album gain albumGain,Path path",
        ),
    ];
    let key = format!("song:{id}");
    let song = app.data::<serde_json::Value>(&key);
    let groups = GROUPS.iter().filter_map(|(name, fields)| {
        let fields = fields.split(',').filter_map(|field| {
            let (label, key) = field.rsplit_once(' ').expect("label and key");
            let content = txt(song_field(app, id, song?, key)?, 16.0);
            let content = content.wrapping(text::Wrapping::WordOrGlyph);
            Some(column![content, sub(label, 14.0)].spacing(2).into())
        });
        let fields: Vec<El> = fields.collect();
        let shown = !fields.is_empty();
        let fields = Column::with_children(fields).spacing(16);
        shown.then(|| column![bold(*name, 20.0), fields].spacing(16).into())
    });
    let note = match app.data::<String>(&key) {
        Some(error) => Some(sub(error, 14.0)),
        None => song
            .is_none()
            .then(|| sub("Loading the song details.", 14.0)),
    };
    let list = Column::with_children(groups).push(note).spacing(32);
    let list = scroll(list.padding(24).width(Fill)).height(Fill);
    let title = song.and_then(|s| s["title"].as_str()).unwrap_or_default();
    let head = row![bold("Song details", 24.0).width(Fill), close_btn(20.0)];
    let head = column![head.align_y(Center), ell(title, 392.0, 16.0, Bold)];
    let body = column![container(head).padding(24), pages::rule(), list];
    let body = container(body).width(440).height(542);
    body.style(fill(theme::PANEL, 8.0)).into()
}

struct Question<'a> {
    title: &'static str,
    message: Vec<Span<'a>>,
    cancel: (&'static str, Message),
    accept: (&'static str, Message),
}

fn duplicates_question<'a>(
    app: &'a App,
    name: Span<'a>,
    playlist: &crate::api::Id,
    ids: &[crate::api::Id],
) -> Question<'a> {
    let saved = app.data::<(Playlist, Vec<Song>)>(&format!("playlist:{playlist}"));
    let is_new = |id: &&_| !saved.is_some_and(|(_, songs)| songs.iter().any(|s| s.id == **id));
    let new: Vec<_> = ids.iter().filter(is_new).cloned().collect();
    let (what, all, accept) = match new.is_empty() {
        true => ("This is", "Add anyway", ("Don't add", Message::MenuClose)),
        false => {
            let add = Message::PlAdd(playlist.clone(), new);
            ("Some of these are", "Add all", ("Add new ones", add))
        }
    };
    let what = Span::new(format!("{what} already in the playlist "));
    Question {
        title: "Already added",
        message: vec![what, name, Span::new(".")],
        cancel: (all, Message::Confirm),
        accept,
    }
}

fn confirm<'a>(app: &'a App, id: &str, kind: u8) -> El<'a> {
    let strong = |words| Span::new(words).font(theme::figtree(Bold));
    let name = strong(app.playlist(id).map_or("", |p| p.name.as_str()));
    let cancel = ("Cancel", Message::MenuClose);
    let question = match (kind, &app.held) {
        (ADD_DUPLICATES, Some(Message::PlAdd(playlist, ids))) => {
            duplicates_question(app, name, playlist, ids)
        }
        (DELETE_PLAYLIST, _) => {
            let (start, middle) = (Span::new("This will delete "), Span::new(" from "));
            Question {
                title: "Delete from Your Library?",
                message: vec![start, name, middle, strong("Your Library.")],
                cancel,
                accept: ("Delete", Message::PlDel(id.into())),
            }
        }
        _ => {
            let count = app.queue.len();
            let message = format!("This removes the {count} songs that are in the queue now.");
            Question {
                title: "Replace the queue?",
                message: vec![Span::new(message)],
                cancel,
                accept: ("Replace", Message::Confirm),
            }
        }
    };
    let (shades, color) = match kind {
        DELETE_PLAYLIST => ([color!(0xe91429), color!(0xd81326), color!(0xa60e1d)], TEXT),
        _ => ([ACCENT, theme::ACCENT_HOVER, theme::ACCENT_DARK], BG),
    };
    let message = Rich::<(), Message>::with_spans(question.message);
    let (cancel, accept) = (question.cancel, question.accept);
    let buttons = row![
        Space::new().width(Fill),
        action(cancel.0, [CLEAR; 3], BG, 0, Some(cancel.1)),
        action(accept.0, shades, color, 32, Some(accept.1))
    ];
    let buttons = buttons.spacing(16).align_y(Center);
    let body = column![
        bold(question.title, 24.0).color(BG),
        message.size(14).color(BG),
        buttons.padding(padding::top(24))
    ];
    let body = container(body.spacing(8).width(420).padding(32));
    body.style(fill(TEXT, 8.0)).into()
}

fn edit_playlist<'a>(app: &'a App, id: &str) -> El<'a> {
    let name = app.new_pl.trim();
    let editor = app.new_pl_desc.as_ref().expect("an open editor");
    let public = app.new_pl_public;
    let save = (!name.is_empty()).then(|| {
        let description = editor.text().trim().to_string();
        Message::Edit(id.into(), name.into(), description, public)
    });
    let name = text_input("Add a name", &app.new_pl)
        .id(LAYER)
        .on_input(|name| act(move |a| a.new_pl.clone_from(&name)))
        .on_submit_maybe(save.clone())
        .style(theme::input(
            [theme::MENU_HOVER; 2],
            [GREY; 2],
            [0.0, 1.0],
            4.0,
        ))
        .padding(11)
        .size(14);
    let error = save
        .is_none()
        .then(|| txt("Enter a name.", 12.0).color(theme::ERR));
    let description = text_editor(editor)
        .id(LAYER)
        .placeholder("Add an optional description")
        .on_action(|action| {
            act(move |a| {
                let editor = a.new_pl_desc.as_mut().expect("an open editor");
                editor.perform(action.clone());
            })
        })
        .height(124)
        .padding(8)
        .size(14)
        .style(|_, status| {
            let focused = matches!(status, text_editor::Status::Focused { .. });
            let edge = Border::default().color(GREY).rounded(4.0);
            text_editor::Style {
                background: theme::MENU_HOVER.into(),
                border: edge.width(f32::from(focused)),
                placeholder: SUB,
                value: TEXT,
                selection: tint(0.3),
            }
        });
    let fields = column![column![name, error].spacing(6), description].spacing(16);
    let art = app.playlist(id).map_or("", |p| &*p.cover);
    let fields = row![cover(app, art, 180.0, false), fields].spacing(16);
    let head = row![bold("Edit details", 24.0).width(Fill), close_btn(20.0)];
    let top = column![head.align_y(Center), fields.padding(padding::right(9))];
    let (glyph, label) = match public {
        true => (icon::LOCK, "Make private"),
        false => (icon::GLOBE, "Make public"),
    };
    let flip = act(|a| a.new_pl_public ^= true);
    let flip = theme::pill_btn(row![icon(glyph, 16.0), bold(label, 14.0)].spacing(8), flip);
    let flip = flip.padding(Padding::new(6.0).left(11).right(15));
    let white = [TEXT, color!(0xf0f0f0), color!(0xf0f0f0)];
    let buttons = row![
        grow(flip, 0.0),
        Space::new().width(Fill),
        action("Save", white, BG, 32, save)
    ];
    let buttons = buttons.align_y(Center).padding(padding::right(9));
    let body = column![top.spacing(24), buttons].spacing(8).width(524);
    let body = body.padding(Padding::new(24.0).top(22).right(15));
    container(body).style(fill(MENU, 8.0)).into()
}
