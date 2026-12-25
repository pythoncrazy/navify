use std::collections::HashSet;

use super::*;
use crate::pages::Found;
use iced::widget::text::{Rich, Span};

pub const QUICK_ROW: f32 = 64.0;
pub const QUICK_LIST: &str = "quick list";

pub(super) fn modal<'a>(app: &'a App, id: &str, kind: u8) -> El<'a> {
    match kind {
        modal::SHORTCUTS => shortcuts(app),
        modal::SONG => song_details(app, id),
        modal::ARTIST => artist_details(app, id),
        modal::QUICK => quick_search(app),
        modal::DELETE | modal::REPLACE_QUEUE | modal::DUPLICATE => confirm(app, id, kind),
        _ => edit_playlist(app, id),
    }
}

fn card<'a>(body: impl Into<El<'a>>, color: Color, radius: f32, size: [f32; 2]) -> El<'a> {
    let card = container(body).width(size[0]).height(size[1]);
    card.style(fill(color, radius)).into()
}

fn close_btn<'a>(size: f32) -> El<'a> {
    let close = Message::MenuClose;
    layer_btn(tool_btn(icon(icon::X, size), None), close, 16.0)
}

fn answer<'a>(
    (label, message): (&'static str, impl Into<Option<Message>>),
    shades: [Color; 3],
    color: Color,
    space: u16,
) -> El<'a> {
    let style = theme::solid(shades, color);
    let answer = press(bold(label, 16.0), [14, space], style, None);
    layer_btn(answer, message, 500.0)
}

fn quick_row<'a>(app: &'a App, found: Found<'a>, chosen: bool, width: f32) -> El<'a> {
    let room = width - 17.0 - 40.0 - 16.0 - 100.0;
    let name = ell(found.name, room, 16.0, Medium).color(either(found.live, ACCENT, TEXT));
    let by = (!found.by.is_empty()).then(|| ell(found.by, room, 14.0, Normal).color(SUB));
    let kind = ["Artist", "Album", "Track", "Playlist"][found.kind];
    let line = across![16;
        cover(app, found.cover, 40.0, found.kind == ARTIST), down![0; name, by].width(Fill),
        tag(txt(kind, 14.0), [4, 8])
    ];
    let line = line.height(Fill);
    let shades = [either(chosen, 0.1, 0.0), 0.1, 0.1].map(tint);
    let open = task(move |a| close_and(a, Some(found.open.clone())));
    let line = press(line, [0, 17], theme::btn(shades, [TEXT; 3], 4.0), open);
    line.width(width).height(QUICK_ROW).into()
}

fn close_and(app: &mut App, message: Option<Message>) -> iced::Task<Message> {
    let close = app.update(Message::MenuClose);
    close.chain(iced::Task::batch(message.map(|m| app.update(m))))
}

fn quick_search(app: &App) -> El<'_> {
    let (rows, at) = pages::quick(app);
    let chosen = rows.get(at);
    let chosen = chosen.map(|found| (found.open.clone(), found.play.clone()));
    let submit = task(move |a| {
        let chosen = chosen.clone();
        let chosen = chosen.map(|(open, play)| either(pressed_mods().shift(), play, open));
        close_and(a, chosen)
    });
    let style = |theme: &_, status| {
        let mut style = theme::input([TEXT; 2], [CLEAR; 2], [0.0; 2], 24.0)(theme, status);
        (style.value, style.icon, style.placeholder) = (BG, BG, color!(0x6a6a6a));
        style.selection = BG.scale_alpha(0.2);
        style
    };
    let find = app.search.quick.as_deref().unwrap_or("");
    let field = big_search(find, LAYER, 2).on_submit(submit).style(style);
    let field = field.padding(Padding::new(13.0).right(either(find.is_empty(), 13.0, 44.0)));
    let clear = (!find.is_empty()).then(|| {
        let clear = task(|a| {
            let top = a.type_search(String::new(), 2, false);
            iced::Task::batch(top).chain(iced::widget::operation::focus(LAYER))
        });
        let style = theme::btn([CLEAR; 3], [color!(0x6a6a6a), BG, BG], 0.0);
        let button = tip(press(icon(icon::X, 20.0), 0, style, clear), "Clear", Bottom);
        right_center(container(button).padding(padding::right(14)))
    });
    let field = stack![field, clear];
    let hint = |keys: &[&str], label: &'static str| {
        let keys = keys.iter().map(|k| keycaps(k, 12.0, SUB).into());
        across![4; Row::with_children(keys).spacing(4), txt(label, 12.0).color(SUB)]
    };
    let hints = row![
        hint(&["\u{2191}", "\u{2193}"], "Navigate"),
        container(hint(&["Enter"], "Open")).center_x(Fill),
        hint(&["Shift", "Enter"], "Play"),
    ];
    let text = find.trim();
    let searched = !text.is_empty() && app.pages.cache.contains_key(&format!("search:{text}"));
    let none = (searched && rows.is_empty()).then(|| pages::no_results(text));
    let rows = rows.into_iter().enumerate();
    let width = (app.view_size().0 - 32.0).min(722.0);
    let rows = rows.map(|(n, found)| quick_row(app, found, n == at, width - 32.0));
    let list = Column::with_children(rows.chain(none)).width(width - 16.0);
    let list = scroll(list).id(QUICK_LIST);
    let head = down![16; field, container(hints).padding([0, 16])];
    let body = down![16; head.padding(padding::right(16)), list.height(Fill)];
    let height = (app.view_size().1 - 64.0).min(800.0);
    let body = body.padding(Padding::new(16.0).right(0));
    card(body, color!(0x181818), 8.0, [width, height])
}

fn shortcuts(app: &App) -> El<'_> {
    let keys = |combo: &str| {
        let keys = key_label(combo);
        keycaps(if keys.is_empty() { "Not set" } else { &keys }, 16.0, TEXT)
    };
    let line = |key: &crate::app::KeyAction| {
        let keys = keys(key.binding(&app.cfg.settings));
        let line = across![0; txt(key.label, 16.0).width(Fill), keys];
        line.height(32).into()
    };
    let mut actions = crate::app::KEYS.iter();
    let groups = crate::app::KEY_GROUPS.iter().map(|&(name, count)| {
        let lines = Column::with_children(actions.by_ref().take(count).map(line));
        down![16; bold(name, 24.0), lines.spacing(16)].into()
    });
    let list = Column::with_children(groups).spacing(24);
    let list = list.padding(padding::right(16));
    let end = txt("to open or close this dialog.", 16.0);
    let hint = (!app.binding("shortcuts").is_empty())
        .then(|| across![6; txt("Press", 16.0), keys(app.binding("shortcuts")), end]);
    let title = container(bold("Keyboard Shortcuts", 32.0)).center_y(42);
    let close = container(close_btn(32.0)).align_right(Fill);
    let body = down![0;
        container(down![12; title, hint]).padding(Padding::new(24.0).top(23).bottom(18)),
        pages::rule(), container(scroll(list).height(Fill)).padding(Padding::new(24.0).top(22))
    ];
    let body = stack![body, close.padding(padding::top(16).right(17))];
    let height = (app.view_size().1 - 218.0).max(300.0);
    card(body, ELEVATED, 4.0, [500.0, height])
}

fn artist_details<'a>(app: &'a App, id: &str) -> El<'a> {
    const PHOTO_HEIGHT: f32 = 432.0;
    let key = format!("artist:{id}");
    let artist = app.data::<ArtistPage>(&key);
    let info = app.data::<Info>(&format!("info:{id}"));
    let biography = info.map_or(String::new(), |i| pages::plain(&i.biography));
    let photo = app.image(&format!("b18:{}", app.artist_cover(id)), LARGE);
    let photo = photo.map(|handle| wide_photo(handle, PHOTO_HEIGHT, border::top(8)));
    let style = theme::solid([0.7, 0.8, 0.7].map(|alpha| BG.scale_alpha(alpha)), TEXT);
    let x = square(icon(icon::X, 16.0).center(), 32.0, style, None);
    let x = container(layer_btn(x, Message::MenuClose, 16.0)).align_right(Fill);
    let photo = container(photo).width(Fill).height(PHOTO_HEIGHT);
    let top = stack![photo, x.padding(16)];
    let counts = artist.map_or([0; 3], |(a, _)| [a.album_count, a.song_count, a.play_count]);
    let counts = counts.into_iter().zip(["Albums", "Songs", "Plays"]);
    let counts = counts.filter(|(count, _)| *count > 0);
    let counts = counts
        .map(|(count, label)| down![0; bold(fmt_n(count as usize), 32.0), sub(label, 14.0)].into());
    let error = app.data::<String>(&key).map(String::as_str);
    let note = error.or(artist.is_none().then_some("Loading the artist details."));
    let counts = Column::with_children(counts).push(note.map(|note| sub(note, 14.0)));
    let counts = counts.spacing(40).width(180);
    let body = row![counts, sub(biography, 16.0).width(Fill)].padding(40);
    let size = [768.0, app.view_size().1 * 0.7];
    let page = scroll(down![0; top, body]).id(LAYER_SCROLL);
    card(page, theme::PANEL, 8.0, size)
}

fn song_field(app: &App, id: &str, song: &serde_json::Value, key: &str) -> Option<String> {
    let value = song.get(key)?;
    let plays = || u64::from(app.edits.plays.get(id).copied().unwrap_or(0));
    let same = |other| song.get(other) == Some(value);
    let content = match key {
        "size" => format!("{:.1} MB", value.as_f64()? / 1e6),
        "duration" => fmt_dur(value.as_f64()? as f32),
        "created" | "played" => pages::date(value.as_str()?, false),
        "playCount" => fmt_n(plays().max(value.as_u64()?) as usize),
        "displayAlbumArtist" if same("artist") || same("displayArtist") => return None,
        _ => value.as_str().map_or_else(|| value.to_string(), Into::into),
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
    const GROUPS: &str = "Artist:Artist artist,Album artist displayAlbumArtist;\
        Composition & Lyrics:Composer displayComposer;\
        Your listening:Plays playCount,Last played played,Added created;\
        Song:Album album,Genre genre,Year year,Disc discNumber,Track track,\
        Duration duration,BPM bpm,Comment comment;\
        File:Format suffix,Bit rate bitRate,Sample rate samplingRate,Bit depth bitDepth,\
        Channels channelCount,Size size,Track gain trackGain,Album gain albumGain,Path path";
    let key = format!("song:{id}");
    let song = app.data::<serde_json::Value>(&key);
    let groups = GROUPS.split(';').filter_map(|group| {
        let (name, fields) = group.split_once(':').expect("name and fields");
        let mut fields = fields.split(',').filter_map(|field| {
            let (label, key) = field.rsplit_once(' ').expect("label and key");
            let content = txt(song_field(app, id, song?, key)?, 16.0);
            Some(down![2; content.wrapping(text::Wrapping::WordOrGlyph), sub(label, 14.0)].into())
        });
        let fields = Column::with_children([fields.next()?]).extend(fields);
        Some(down![16; bold(name, 20.0), fields.spacing(16)].into())
    });
    let error = app.data::<String>(&key).map(String::as_str);
    let note = error.or(song.is_none().then_some("Loading the song details."));
    let note = note.map(|note| sub(note, 14.0));
    let list = Column::with_children(groups).push(note).spacing(32);
    let list = scroll(list.padding(24).width(Fill)).height(Fill);
    let title = song.and_then(|s| s["title"].as_str()).unwrap_or_default();
    let head = row![bold("Song details", 24.0).width(Fill), close_btn(20.0)];
    let head = down![0; head.align_y(Center), ell(title, 392.0, 16.0, Bold)];
    let body = down![0; container(head).padding(24), pages::rule(), list];
    card(body, theme::PANEL, 8.0, [440.0, 542.0])
}

fn confirm<'a>(app: &'a App, id: &str, kind: u8) -> El<'a> {
    let strong = |words| Span::new(words).font(theme::figtree(Bold));
    let name = strong(app.playlist(id).map_or("", |p| p.name.as_str()));
    let cancel = ("Cancel", Message::MenuClose);
    let (title, message, cancel, accept) = match (kind, &app.held_message) {
        (modal::DUPLICATE, Some(Message::AddToPlaylist(playlist, ids))) => {
            let mut new_ids: HashSet<_> = ids.iter().collect();
            for id in app.playlist_ids(playlist).into_iter().flatten() {
                new_ids.remove(id);
                if new_ids.is_empty() {
                    break;
                }
            }
            let is_new = |id: &&_| new_ids.contains(id);
            let new: Vec<_> = ids.iter().filter(is_new).cloned().collect();
            let what = either(ids.len() > 1, "These are", "This is");
            let (what, all, accept) = match new.is_empty() {
                true => (what, "Add anyway", ("Don't add", Message::MenuClose)),
                false => {
                    let add = Message::AddToPlaylist(playlist.clone(), new);
                    ("Some of these are", "Add all", ("Add new ones", add))
                }
            };
            let what = Span::new(format!("{what} already in the playlist "));
            let message = vec![what, name, Span::new(".")];
            ("Already added", message, (all, Message::Confirm), accept)
        }
        (modal::DELETE, _) => {
            let (start, middle) = (Span::new("This will delete "), Span::new(" from "));
            let message = vec![start, name, middle, strong("Your Library.")];
            let id: crate::api::Id = id.into();
            let delete = ("Delete", task(move |a| a.delete_playlist(id.clone())));
            ("Delete from Your Library?", message, cancel, delete)
        }
        _ => {
            let count = pages::plural(app.queue.len() as u32, "song");
            let replace = ("Replace", Message::Confirm);
            let message = vec![Span::new(format!("This removes {count} from the queue."))];
            ("Replace the queue?", message, cancel, replace)
        }
    };
    let (shades, color) = match kind {
        modal::DELETE => ([color!(0xe91429), color!(0xd81326), color!(0xa60e1d)], TEXT),
        _ => ([ACCENT, theme::ACCENT_HOVER, theme::ACCENT_DARK], BG),
    };
    let cancel = answer(cancel, [CLEAR; 3], BG, 0);
    let buttons = across![16; horizontal(), cancel, answer(accept, shades, color, 32)];
    let message = Rich::<(), Message>::with_spans(message).size(14).color(BG);
    let body = down![0; bold(title, 24.0).color(BG), message, buttons.padding(padding::top(24))];
    let body = container(body.spacing(8).width(420).padding(32));
    body.style(fill(TEXT, 8.0)).into()
}

fn edit_playlist<'a>(app: &'a App, id: &str) -> El<'a> {
    let name = app.form.name.trim();
    let public = app.form.public;
    let save = (!name.is_empty()).then(|| {
        let editor = app.form.description.as_ref().expect("an open editor");
        let description = editor.text().trim().to_string();
        Message::EditPlaylist(id.into(), name.into(), description, public)
    });
    let fields = playlist_fields(app, save.clone());
    let art = app.playlist(id).map_or("", |p| &*p.cover);
    let art = cover(app, art, 180.0, false);
    let head = across![0; bold("Edit details", 24.0).width(Fill), close_btn(20.0)];
    let top = down![24; head, row![art, fields].spacing(16).padding(padding::right(9))];
    let glyph = either(public, icon::LOCK, icon::GLOBE);
    let label = either(public, "Make private", "Make public");
    let label = row![icon(glyph, 16.0), bold(label, 14.0)].spacing(8);
    let flip = act(|a| a.form.public ^= true);
    let pill = theme::pill_btn(label, None).padding(Padding::new(6.0).left(11).right(15));
    let flip = layer_btn(pill, flip, 500.0);
    let white = [TEXT, color!(0xf0f0f0), color!(0xf0f0f0)];
    let buttons = across![0; grow(flip, 0.0), horizontal(), answer(("Save", save), white, BG, 32)];
    let body = down![8; top, buttons.padding(padding::right(9))].width(524);
    let body = body.padding(Padding::new(24.0).top(22).right(15));
    container(body).style(fill(MENU, 8.0)).into()
}

fn playlist_fields(app: &App, save: Option<Message>) -> El<'_> {
    let editor = app.form.description.as_ref().expect("an open editor");
    let error = save
        .is_none()
        .then(|| txt("Enter a name.", 12.0).color(theme::ERR));
    let style = theme::input([theme::MENU_HOVER; 2], [GREY; 2], [0.0, 1.0], 4.0);
    let name = text_input("Add a name", &app.form.name).id(LAYER);
    let name = name.on_input(|name| act(move |a| a.form.name.clone_from(&name)));
    let name = name.on_submit_maybe(save).style(style);
    let name = name.padding(11).size(14);
    let edit = |action: text_editor::Action| {
        act(move |a| {
            let editor = a.form.description.as_mut().expect("an open editor");
            editor.perform(action.clone());
        })
    };
    let style = |_: &_, status| {
        let focused = matches!(status, text_editor::Status::Focused { .. });
        let edge = border::rounded(4).color(GREY);
        text_editor::Style {
            background: theme::MENU_HOVER.into(),
            border: edge.width(f32::from(focused)),
            placeholder: SUB,
            value: TEXT,
            selection: tint(0.3),
        }
    };
    let description = text_editor(editor).id(LAYER).on_action(edit);
    let description = description.placeholder("Add an optional description");
    let description = description.height(124).padding(11).size(14).style(style);
    down![16; down![6; name, error], description].into()
}
