use std::collections::HashSet;

use super::*;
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

fn card<'a>(body: impl Into<El<'a>>, color: Color, r: f32, w: f32, h: impl Into<Length>) -> El<'a> {
    let card = container(body).width(w).height(h);
    card.style(fill(color, r)).into()
}

fn close_btn<'a>(size: f32) -> El<'a> {
    let close = tool_btn(icon(icon::X, size), None);
    focus_btn(close, Message::MenuClose, 16.0, true)
}

fn answer<'a>(
    (label, msg): (&'static str, impl Into<Option<Message>>),
    shades: [Color; 3],
    color: Color,
    pad: [u16; 2],
) -> El<'a> {
    let style = theme::solid(shades, color);
    let btn = press(bold(label, 16.0), pad, style, None);
    focus_btn(btn, msg, 500.0, true)
}

fn load_note<'a>(app: &'a App, key: &str, loaded: bool, wait: &'static str) -> Option<Text<'a>> {
    let error = app.data::<String>(key).map(String::as_str);
    error.or((!loaded).then_some(wait)).map(|n| sub(n, 14.0))
}

fn quick_search(app: &App) -> El<'_> {
    let close_and = |a: &mut App, msg: Option<Message>| {
        let close = a.update(Message::MenuClose);
        close.chain(iced::Task::batch(msg.map(|m| a.update(m))))
    };
    let (rows, at) = pages::quick(app);
    let chosen = rows.get(at).map(|f| (f.open.clone(), f.play.clone()));
    let pick = |(o, p)| either(pressed_mods().shift(), p, o);
    let submit = task(move |a| close_and(a, chosen.clone().map(pick)));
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
    let width = (app.view_size().0 - 32.0).min(722.0);
    let (row_w, room) = (width - 32.0, width - 205.0);
    let rows = rows.into_iter().enumerate().map(|(n, found)| {
        let name = ell(found.name, room, 16.0, Medium).color(either(found.live, ACCENT, TEXT));
        let by = (!found.by.is_empty()).then(|| ell(found.by, room, 14.0, Normal).color(SUB));
        let kind = ["Artist", "Album", "Track", "Playlist"][found.kind];
        let art = cover(app, found.cover, 40.0, found.kind == ARTIST);
        let line = across![16; art, down![0; name, by].width(Fill), tag(txt(kind, 14.0), [4, 8])];
        let shades = [either(n == at, 0.1, 0.0), 0.1, 0.1].map(tint);
        let open = task(move |a| close_and(a, Some(found.open.clone())));
        let style = theme::btn(shades, [TEXT; 3], 4.0);
        let line = press(line.height(Fill), [0, 17], style, open);
        line.width(row_w).height(QUICK_ROW).into()
    });
    let list = Column::with_children(rows.chain(none))
        .width(width - 16.0)
        .padding(padding::bottom(8));
    let head = down![16; field, container(hints).padding([0, 16])].padding(padding::right(16));
    let body = down![16; head, scroll(list).id(QUICK_LIST).height(Fill)];
    let height = (app.view_size().1 - 64.0).min(800.0);
    let body = body.padding(Padding::new(16.0).right(0));
    card(body, color!(0x181818), 8.0, width, height)
}

fn shortcuts(app: &App) -> El<'_> {
    let keys = |combo: &str, size| {
        let keys = key_label(combo);
        keycaps(if keys.is_empty() { "Not set" } else { &keys }, size, TEXT)
    };
    let line = |key: &crate::app::KeyAction| {
        let bind = keys(key.binding(&app.cfg.settings), 16.0);
        let line = across![0; txt(key.1, 16.0).width(Fill), bind];
        line.height(32).into()
    };
    let mut actions = crate::app::KEYS.iter();
    let groups = crate::app::KEY_GROUPS.iter().map(|&(name, count)| {
        let lines = Column::with_children(actions.by_ref().take(count).map(line));
        down![16; bold(name, 24.0), lines.spacing(16)].into()
    });
    let list = Column::with_children(groups).spacing(24);
    let list = list.padding(padding::right(16));
    let bind = app.binding("shortcuts");
    let alt = (bind == "C+/").then(|| across![6; txt("or", 14.0), keycaps("?", 14.0, TEXT)]);
    let end = txt("to open or close this dialog.", 14.0);
    let hint =
        (!bind.is_empty()).then(|| across![6; txt("Press", 14.0), keys(bind, 14.0), alt, end]);
    let title = container(bold("Keyboard Shortcuts", 32.0)).center_y(42);
    let close = container(close_btn(20.0)).align_right(Fill);
    let body = down![0;
        container(down![12; title, hint]).padding(Padding::new(24.0).top(23).bottom(18)),
        pages::rule(), container(scroll(list).height(Fill)).padding(Padding::new(24.0).top(22))
    ];
    let body = stack![body, close.padding(padding::top(16).right(17))];
    let height = (app.view_size().1 - 218.0).max(300.0);
    card(body, ELEVATED, 4.0, 500.0, height)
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
    let x = container(focus_btn(x, Message::MenuClose, 16.0, true)).align_right(Fill);
    let photo = container(photo).width(Fill).height(PHOTO_HEIGHT);
    let top = stack![photo, x.padding(16)];
    let counts = artist.map_or([0; 3], |(a, _)| [a.album_count, a.song_count, a.play_count]);
    let counts = counts.into_iter().zip(["Albums", "Songs", "Plays"]);
    let counts = counts.filter(|(n, _)| *n > 0);
    let counts = counts.map(|(n, l)| down![0; bold(fmt_n(n as usize), 32.0), sub(l, 14.0)].into());
    let note = load_note(app, &key, artist.is_some(), "Loading the artist details.");
    let counts = Column::with_children(counts).push(note).spacing(40);
    let body = row![counts.width(180), sub(biography, 16.0).width(Fill)].padding(40);
    let page = scroll(down![0; top, body]).id(LAYER_SCROLL);
    card(page, theme::PANEL, 8.0, 768.0, app.view_size().1 * 0.7)
}

fn song_details<'a>(app: &'a App, id: &str) -> El<'a> {
    const GROUPS: &str = "Artist:Artist artist,Album artist displayAlbumArtist;\
        Composition & Lyrics:Composer displayComposer;\
        Your listening:Plays playCount,Last played played,Added created;\
        Song:Album album,Genre genre,Year year,Disc discNumber,Track track,\
        Duration duration,BPM bpm,Comment comment;\
        File:Format suffix,Bit rate bitRate/ kbps,Sample rate samplingRate/ Hz,\
        Bit depth bitDepth/ bits,Channels channelCount,Size size,\
        Track gain trackGain/ dB,Album gain albumGain/ dB,Path path";
    let key = format!("song:{id}");
    let song = app.data::<serde_json::Value>(&key);
    let plays = u64::from(app.edits.plays.get(id).copied().unwrap_or(0));
    let groups = GROUPS.split(';').filter_map(|group| {
        let (name, fields) = group.split_once(':').expect("name and fields");
        let mut fields = fields.split(',').filter_map(|field| {
            let (field, unit) = field.split_once('/').unwrap_or((field, ""));
            let (label, key) = field.rsplit_once(' ').expect("label and key");
            let song = song?;
            let value = song.get(key)?;
            let same = |other| song.get(other) == Some(value);
            let content = match key {
                "size" => format!("{:.1} MB", value.as_f64()? / 1e6),
                "duration" => fmt_dur(value.as_f64()? as f32),
                "created" | "played" => pages::date(value.as_str()?, false),
                "playCount" => fmt_n(plays.max(value.as_u64()?) as usize),
                "displayAlbumArtist" if same("artist") || same("displayArtist") => return None,
                _ => value.as_str().map_or_else(|| value.to_string(), Into::into),
            };
            let content = (!content.is_empty() && content != "0").then(|| content + unit)?;
            let content = txt(content, 16.0).wrapping(text::Wrapping::WordOrGlyph);
            let artist_id = (key == "artist")
                .then(|| {
                    let first = || {
                        song.get("artists")?
                            .as_array()?
                            .first()?
                            .get("id")?
                            .as_str()
                    };
                    song.get("artistId")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .or_else(|| first().filter(|s| !s.is_empty()))
                })
                .flatten();
            if let Some(aid) = artist_id {
                let starred = app.find_artist(aid).is_some_and(|a| a.starred);
                let on = app.star_state(ARTIST, aid).unwrap_or(starred);
                let args = (ARTIST, Arc::from(aid), !on);
                let flip = with(|a, (k, id, on)| a.set_starred(k, vec![id], on), args);
                let aid = aid.to_owned();
                let open = task(move |a| {
                    let close = a.update(Message::MenuClose);
                    close.chain(a.update(go("artist", &aid)))
                });
                let info = btn(down![2; content, sub(label, 14.0)], open).width(Fill);
                return Some(
                    across![8; info, pill(either(on, "Following", "Follow"), flip)].into(),
                );
            }
            Some(down![2; content, sub(label, 14.0)].into())
        });
        let fields = Column::with_children([fields.next()?]).extend(fields);
        Some(down![24; bold(name, 20.0), fields.spacing(16)].into())
    });
    let note = load_note(app, &key, song.is_some(), "Loading the song details.");
    let list = Column::with_children(groups).push(note).spacing(32);
    let list = scroll(list.padding(24).width(Fill)).height(Fill);
    let title = song.and_then(|s| s["title"].as_str()).unwrap_or_default();
    let head = across![0; bold("Song details", 24.0).width(Fill), close_btn(20.0)];
    let head = down![0; head, ell(title, 392.0, 14.0, Medium)];
    let body = down![0; container(head).padding(24), pages::rule(), list];
    card(body, theme::PANEL, 8.0, 440.0, 542.0)
}

fn confirm<'a>(app: &'a App, id: &str, kind: u8) -> El<'a> {
    let strong = |words| Span::new(words).font(theme::figtree(Bold));
    let name = strong(app.playlist(id).map_or("", |p| p.name.as_str()));
    let cancel = ("Cancel", Message::MenuClose);
    let (title, message, cancel, accept) = match (kind, &app.held_message) {
        (modal::DUPLICATE, Some(Message::AddToPlaylist(playlist, ids))) => {
            let have: HashSet<_> = app.playlist_ids(playlist).into_iter().flatten().collect();
            let new: Vec<_> = ids.iter().filter(|i| !have.contains(i)).cloned().collect();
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
            let delete = ("Delete", with(App::delete_playlist, id.into()));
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
    let cancel = answer(cancel, [CLEAR; 3], BG, [13, 0]);
    let buttons = across![16; horizontal(), cancel, answer(accept, shades, color, [13, 32])];
    let message = Rich::<(), Message>::with_spans(message).size(14).color(BG);
    let body = down![8; bold(title, 24.0).color(BG), message, buttons.padding(padding::top(24))];
    card(body.padding(32), TEXT, 8.0, 420.0, Shrink)
}

fn edit_playlist<'a>(app: &'a App, id: &str) -> El<'a> {
    let (name, public) = (app.form.name.trim(), app.form.public);
    let editor = app.form.description.as_ref().expect("an open editor");
    let save = (!name.is_empty()).then(|| {
        let args = (id.into(), name.into(), editor.text().trim().into(), public);
        with(App::edit_info, args)
    });
    let error = save.is_none();
    let error = error.then(|| txt("Enter a name.", 12.0).color(theme::ERR));
    let style = theme::input([theme::MENU_HOVER; 2], [GREY; 2], [0.0, 1.0], 4.0);
    let name = text_input("Add a name", &app.form.name).id(LAYER).size(14);
    let name = name.line_height(theme::line_height(18.0));
    let name = name.on_input(|name| act(move |a| a.form.name.clone_from(&name)));
    let name = name.on_submit_maybe(save.clone()).style(style).padding(11);
    let edit = |action: text_editor::Action| {
        act(move |a| {
            let editor = a.form.description.as_mut().expect("an open editor");
            editor.perform(action.clone());
        })
    };
    let style = |_: &_, status| {
        let focused = matches!(status, text_editor::Status::Focused { .. });
        text_editor::Style {
            background: theme::MENU_HOVER.into(),
            border: border::rounded(4).color(GREY).width(f32::from(focused)),
            placeholder: SUB,
            value: TEXT,
            selection: tint(0.3),
        }
    };
    let desc = text_editor(editor).id(LAYER).on_action(edit);
    let desc = desc.placeholder("Add an optional description");
    let desc = desc.height(124).padding(11).size(14).style(style);
    let fields = down![16; down![6; name, error], desc];
    let art = app.playlist(id).map_or("", |p| &*p.cover);
    let art = wrap(
        cover_r(app, art, app.bucket(180.0), 180.0, 4.0),
        Mode::Shadow(4.0),
    );
    let head = across![0; bold("Edit details", 24.0).width(Fill), close_btn(20.0)];
    let top = down![24; head, row![art, fields].spacing(16).padding(padding::right(9))];
    let glyph = either(public, icon::LOCK, icon::GLOBE);
    let label = either(public, "Make private", "Make public");
    let label = row![icon(glyph, 16.0), bold(label, 14.0)].spacing(8);
    let pill = theme::pill_btn(label, None).padding(Padding::new(6.0).left(11).right(15));
    let flip = focus_btn(pill, act(|a| a.form.public ^= true), 500.0, true);
    let white = [TEXT, color!(0xf0f0f0), color!(0xf0f0f0)];
    let buttons =
        across![0; grow(flip, 0.0), horizontal(), answer(("Save", save), white, BG, [14, 32])];
    let body = down![8; top, buttons.padding(padding::right(9))];
    let body = body.padding(Padding::new(24.0).top(22).right(15));
    card(body, MENU, 8.0, 524.0, Shrink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Playlist, Server, Session};
    use iced::advanced::renderer::{Headless, Style};
    use iced::mouse::Cursor;
    use iced_test::runtime::user_interface::{Cache, UserInterface};
    use serde_json::json;

    fn sim<'a>(size: (f32, f32), content: impl Into<El<'a>>) -> iced_test::Simulator<'a, Message> {
        let settings = iced::Settings {
            fonts: theme::FONTS.into_iter().map(Into::into).collect(),
            default_font: theme::figtree(Normal),
            ..Default::default()
        };
        iced_test::Simulator::with_size(settings, size, content)
    }

    fn render<'a>(size: (u32, u32), content: impl Into<El<'a>>) -> Vec<u8> {
        let _ = sim((size.0 as f32, size.1 as f32), Space::new());
        let mut r = iced::futures::executor::block_on(iced::Renderer::new(
            theme::figtree(Normal),
            16.into(),
            Some("tiny-skia"),
        ))
        .expect("tiny-skia");
        let logical = Size::new(size.0 as f32, size.1 as f32);
        let mut ui = UserInterface::build(content, logical, Cache::default(), &mut r);
        ui.draw(
            &mut r,
            &iced::Theme::Dark,
            &Style::default(),
            Cursor::Unavailable,
        );
        r.screenshot(Size::new(size.0, size.1), 1.0, BG)
    }

    fn logged_in() -> App {
        let mut app = App::default();
        let server = Server {
            id: "x".into(),
            url: "http://127.0.0.1:9".into(),
            ..Default::default()
        };
        app.session = Some(Session::new(server));
        app.cfg.settings.window = (1400.0, 900.0);
        app
    }

    #[test]
    fn shortcuts_hint_and_confirm_and_edit_heights_match_spec() {
        let mut app = logged_in();
        {
            let mut ui = sim((600.0, 800.0), shortcuts(&app));
            assert!(ui.find("?").is_ok());
            assert!(ui.find("to open or close this dialog.").is_ok());
        }
        app.cfg
            .settings
            .keys
            .insert("shortcuts".into(), "C+H".into());
        {
            let mut ui = sim((600.0, 800.0), shortcuts(&app));
            assert!(ui.find("?").is_err());
            assert!(ui.find("to open or close this dialog.").is_ok());
        }

        let pl = Playlist {
            id: "p1".into(),
            name: "Mix".into(),
            ..Default::default()
        };
        let lib = Lib {
            playlists: vec![pl],
            ..Default::default()
        };
        app.pages.put("lib".into(), Arc::new(lib));
        let rgba = render((420, 220), confirm(&app, "p1", modal::DELETE));
        let red_rows = (0..220)
            .filter(|&y| {
                (0..420).any(|x| {
                    let p = &rgba[(y * 420 + x) * 4..];
                    p[0] > 0xd0 && p[1] < 0x30 && p[2] < 0x40
                })
            })
            .count();
        assert_eq!(red_rows, 46, "confirm pill height");

        app.form.name = "Mix".into();
        app.form.description = Some(text_editor::Content::new());
        let rgba = render((524, 340), edit_playlist(&app, "p1"));
        let px = |x: usize, y: usize| &rgba[(y * 524 + x) * 4..][..3];
        let name_rows = (50..130)
            .filter(|&y| px(300, y) == [0x3e, 0x3e, 0x3e])
            .count();
        assert_eq!(name_rows, 40, "edit name input height");
        let save_rows = (240..340)
            .filter(|&y| (380..500).any(|x| px(x, y) == [0xff, 0xff, 0xff]))
            .count();
        assert_eq!(save_rows, 48, "edit save pill height");
        assert!(px(100, 260)[0] < 0x28, "edit cover shadow missing");
    }

    #[test]
    fn song_details_artist_row_links_and_follows() {
        let mut app = logged_in();
        app.modal = Some(("s1".into(), modal::SONG));
        app.pages.put(
            "song:s1".into(),
            Arc::new(json!({
                "id": "s1",
                "title": "Track",
                "artist": "The Beatles",
                "artistId": "ar1"
            })),
        );
        let mut ui = sim((500.0, 600.0), song_details(&app, "s1"));
        assert!(ui.find("Follow").is_ok());
        let _ = ui.click("The Beatles").expect("artist link");
        let msgs: Vec<_> = ui.into_messages().collect();
        for m in msgs {
            let _ = app.update(m);
        }
        assert!(app.modal.is_none());
        assert_eq!(app.route, "artist:ar1");
    }
}
