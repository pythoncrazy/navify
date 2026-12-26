use std::collections::HashSet;

use super::*;
use iced::widget::text::{Rich, Span};

pub const QUICK_ROW: f32 = 64.0;
pub const QUICK_LIST: &str = "quick list";

pub(crate) fn modal<'a>(app: &'a App, id: &str, kind: u8) -> El<'a> {
    match kind {
        modal::SHORTCUTS => shortcuts(app),
        modal::SONG => song_details(app, id),
        modal::ARTIST => artist_details(app, id),
        modal::QUICK => quick_search(app),
        modal::DELETE | modal::REPLACE_QUEUE | modal::DUPLICATE => confirm(app, id, kind),
        modal::EDIT => edit_playlist(app, id),
        _ => Space::new().into(),
    }
}

fn fit(room: f32, max: f32) -> f32 {
    (room - 32.0).clamp(1.0, max.max(1.0))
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

fn close_and(a: &mut App, msg: Option<Message>) -> iced::Task<Message> {
    a.hover.take_if(|h| h.starts_with("quick:"));
    let close = iced::Task::batch(a.handle(Message::MenuClose));
    close.chain(iced::Task::batch(msg.and_then(|m| a.handle(m))))
}

fn quick_search(app: &App) -> El<'_> {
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
    let key = format!("search:{text}");
    let loading = !text.is_empty() && rows.is_empty() && app.pages.is_loading(&key);
    let searched = !text.is_empty() && !loading && app.pages.cache.contains_key(&key);
    let none = (searched && rows.is_empty()).then(|| pages::no_results(text));
    let (vw, vh) = app.view_size();
    let (width, height) = (fit(vw, 722.0), (vh - 64.0).clamp(1.0, 800.0));
    let (row_w, room) = ((width - 32.0).max(1.0), (width - 205.0).max(0.0));
    let bones = loading.then(|| {
        let row = |f: f32| {
            let w1 = (room * f).clamp(0.0, 220.0);
            let art = theme::block(40.0, 40.0, CHIP, 4.0);
            let lines = down![8; theme::block(w1, 14.0, CHIP, 4.0), theme::block(w1 * 0.65, 12.0, CHIP, 4.0)];
            let kind = theme::block(52.0_f32.min(row_w), 24.0, CHIP, 4.0);
            let line = across![16; art, lines.width(Fill), kind];
            container(line).padding([0, 17]).width(row_w).height(QUICK_ROW).into()
        };
        Column::with_children([0.55, 0.42, 0.62, 0.48, 0.52].map(row)).into()
    });
    let rows = rows.into_iter().enumerate().map(|(n, found)| {
        let tag_id = format!("quick:{n}");
        let (hot, is_artist) = (hovered(app, &tag_id), found.kind == ARTIST);
        let name = ell(found.name, room, 16.0, Medium).color(either(found.live, ACCENT, TEXT));
        let by = (!found.by.is_empty()).then(|| ell(found.by, room, 14.0, Normal).color(SUB));
        let kind = ["Artist", "Album", "Track", "Playlist"][found.kind];
        let over = hot.then(|| {
            let play = task(move |a| close_and(a, Some(found.play.clone())));
            (found.live && app.playing, play)
        });
        let art = cover_play(
            cover(app, found.cover, 40.0, is_artist),
            40.0,
            is_artist,
            over,
        );
        let line = across![16; art, down![0; name, by].width(Fill), tag(txt(kind, 14.0), [4, 8])];
        let alpha = either(n == at || hot, 0.1, 0.0);
        let open = task(move |a| close_and(a, Some(found.open.clone())));
        let row = container(line.height(Fill))
            .padding([0, 17])
            .width(row_w)
            .height(QUICK_ROW)
            .style(fill(tint(alpha), 4.0));
        track_hover(
            mouse_area(row)
                .on_press(open)
                .interaction(Interaction::Pointer),
            tag_id,
        )
        .into()
    });
    let list = Column::with_children(rows.chain(bones).chain(none)).width((width - 16.0).max(1.0));
    let list = scroll(list.padding(padding::bottom(8))).id(QUICK_LIST);
    let head = down![16; field, container(hints).padding([0, 16])].padding(padding::right(16));
    let body = down![16; head, list.height(Fill)].padding(Padding::new(16.0).right(0));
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
    let (vw, vh) = app.view_size();
    let (width, height) = (fit(vw, 500.0), fit(vh, (vh - 218.0).max(300.0)));
    card(body, ELEVATED, 4.0, width, height)
}

fn artist_details<'a>(app: &'a App, id: &str) -> El<'a> {
    const PHOTO_HEIGHT: f32 = 432.0;
    let (vw, vh) = app.view_size();
    let (width, height) = (fit(vw, 768.0), fit(vh, vh * 0.7));
    let photo_h = (height * 0.45).clamp(1.0, PHOTO_HEIGHT);
    let (key, info_key) = (format!("artist:{id}"), format!("info:{id}"));
    let artist = app.data::<ArtistPage>(&key);
    let info = app.data::<Info>(&info_key);
    let empty_bio = artist.is_some() && !app.pages.is_loading(&info_key);
    let biography = match info
        .map(|i| pages::plain(&i.biography))
        .filter(|b| !b.is_empty())
    {
        Some(bio) => Cow::Owned(bio),
        None => Cow::Borrowed(either(empty_bio, "No artist biography is available.", "")),
    };
    let pad = either(width < 560.0, 24.0, 40.0);
    let top: El<'a> = if let Some(h) = app.image(&format!("b18:{}", app.artist_cover(id)), LARGE) {
        let photo = wide_photo(h, photo_h, border::top(8)).content_fit(ContentFit::Cover);
        let style = theme::solid([0.7, 0.8, 0.7].map(|alpha| BG.scale_alpha(alpha)), TEXT);
        let x = square(icon(icon::X, 16.0).center(), 32.0, style, None);
        let x = container(focus_btn(x, Message::MenuClose, 16.0, true)).align_right(Fill);
        stack![container(photo).width(Fill).height(photo_h), x.padding(16)].into()
    } else {
        let name = artist
            .map(|(a, _)| &*a.name)
            .or_else(|| app.find_artist(id).map(|a| &*a.name))
            .filter(|n| !n.is_empty())
            .unwrap_or("About the artist");
        let room = (width - 2.0 * pad - 40.0).max(0.0);
        let head = across![8; ell(name, room, 24.0, Bold).width(Fill), close_btn(20.0)];
        let head = container(head).height(64).padding([0.0, pad]);
        down![0; head, pages::rule()].into()
    };
    let counts = artist.map_or([0; 3], |(a, _)| [a.album_count, a.song_count, a.play_count]);
    let counts = counts.into_iter().zip(["Albums", "Songs", "Plays"]);
    let counts = counts.filter(|(n, _)| *n > 0);
    let counts = counts.map(|(n, l)| down![0; bold(fmt_n(n as usize), 32.0), sub(l, 14.0)].into());
    let note = load_note(app, &key, artist.is_some(), "Loading the artist details.");
    let counts = Column::with_children(counts).push(note).spacing(40);
    let bio = sub(biography, 16.0)
        .width(Fill)
        .wrapping(text::Wrapping::WordOrGlyph);
    let body = row![counts.width(180), bio].padding(pad);
    let page = scroll(down![0; top, body]).id(LAYER_SCROLL);
    card(page, theme::PANEL, 8.0, width, height)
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
            let row = down![2; content, sub(label, 14.0)];
            let get = |v: &'a serde_json::Value| v.as_str().filter(|s| !s.is_empty());
            if key == "artist"
                && let Some(aid) = get(&song["artistId"]).or_else(|| get(&song["artists"][0]["id"]))
            {
                let open = go("artist", aid);
                let open = task(move |a| close_and(a, Some(open.clone())));
                let starred = app.find_artist(aid).is_some_and(|a| a.starred);
                let follow = star_btn(app, ARTIST, aid, starred, 0.0);
                return Some(across![8; btn(row, open).width(Fill), follow].into());
            }
            Some(row.into())
        });
        let fields = Column::with_children([fields.next()?]).extend(fields);
        Some(down![24; bold(name, 20.0), fields.spacing(16)].into())
    });
    let note = load_note(app, &key, song.is_some(), "Loading the song details.");
    let list = Column::with_children(groups).push(note).spacing(32);
    let list = scroll(list.padding(24).width(Fill)).height(Fill);
    let (vw, vh) = app.view_size();
    let (width, height) = (fit(vw, 440.0), fit(vh, 542.0));
    let title = song.and_then(|s| s["title"].as_str()).unwrap_or_default();
    let head = across![0; bold("Song details", 24.0).width(Fill), close_btn(20.0)];
    let head = down![0; head, ell(title, (width - 48.0).max(0.0), 14.0, Medium)];
    let body = down![0; container(head).padding(24), pages::rule(), list];
    card(body, theme::PANEL, 8.0, width, height)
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
    let message = Rich::<(), Message>::with_spans(message)
        .size(14)
        .color(BG)
        .wrapping(text::Wrapping::WordOrGlyph);
    let body = down![8; bold(title, 24.0).color(BG), message, buttons.padding(padding::top(24))];
    let width = fit(app.view_size().0, 420.0);
    card(body.padding(32), TEXT, 8.0, width, Shrink)
}

fn edit_playlist<'a>(app: &'a App, id: &str) -> El<'a> {
    let Some(editor) = app.form.description.as_ref() else {
        return Space::new().into();
    };
    let (name, public) = (app.form.name.trim(), app.form.public);
    let save = (!name.is_empty()).then(|| {
        let args = (id.into(), name.into(), editor.text().trim().into(), public);
        with(App::edit_info, args)
    });
    let none = save.is_none();
    let error = none.then(|| txt("Enter a name.", 12.0).color(theme::ERR));
    let style = theme::input([theme::MENU_HOVER; 2], [GREY; 2], [0.0, 1.0], 4.0);
    let name = text_input("Add a name", &app.form.name).id(LAYER).size(14);
    let name = name.line_height(theme::line_height(18.0));
    let name = name.on_input(|name| act(move |a| a.form.name.clone_from(&name)));
    let name = name.on_submit_maybe(save.clone()).style(style).padding(11);
    let edit = |action: text_editor::Action| {
        act(move |a| {
            if let Some(editor) = a.form.description.as_mut() {
                editor.perform(action.clone());
            }
        })
    };
    let style = |theme: &_, status| {
        let focused = matches!(status, text_editor::Status::Focused { .. });
        let mut s = text_editor::default(theme, status);
        s.border = border::rounded(4).color(GREY).width(f32::from(focused));
        (s.background, s.selection) = (theme::MENU_HOVER.into(), tint(0.3));
        (s.placeholder, s.value) = (SUB, TEXT);
        s
    };
    let (vw, vh) = app.view_size();
    let (width, max_h) = (fit(vw, 524.0), (vh - 32.0).max(1.0));
    let desc = text_editor(editor).id(LAYER).on_action(edit);
    let desc = desc.placeholder("Add an optional description");
    let desc = desc.wrapping(text::Wrapping::WordOrGlyph);
    let desc = desc.height(124).padding(11).size(14).style(style);
    let fields = down![16; down![6; name, error], desc];
    let art_sz = (width - 240.0).clamp(96.0, 180.0);
    let art = app.playlist(id).map_or("", |p| &*p.cover);
    let art = cover_r(app, art, app.bucket(art_sz), art_sz, 4.0);
    let art = wrap(art, Mode::Shadow(4.0));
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
    let (body, height): (El<'_>, Length) = match max_h < 350.0 {
        true => (scroll(body).id(LAYER_SCROLL).into(), max_h.into()),
        false => (body.into(), Shrink),
    };
    card(body, MENU, 8.0, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Album, Artist};

    fn sim<'a>(size: (f32, f32), view: El<'a>) -> iced_test::Simulator<'a, Message> {
        let settings = iced::Settings {
            fonts: theme::FONTS.map(Into::into).into(),
            default_font: theme::figtree(Normal),
            ..Default::default()
        };
        iced_test::Simulator::with_size(settings, size, view)
    }

    #[test]
    fn artist_modal_without_photo_collapses_header_and_handles_empty_bio() {
        let mut a = App::default();
        let artist = Artist {
            id: "ar".into(),
            name: "Miles".into(),
            album_count: 4,
            ..Default::default()
        };
        a.pages
            .put("artist:ar".into(), Arc::new((artist, Vec::<Album>::new())));
        let mut ui = sim((800.0, 700.0), modal(&a, "ar", modal::ARTIST));
        assert!(ui.find("Miles").is_ok());
        assert!(ui.find("No artist biography is available.").is_ok());
        let albums = ui.find("Albums").expect("albums count").bounds();
        assert!(albums.y < 180.0, "header did not collapse: {albums:?}");
        drop(ui);

        a.pages.pending.insert("info:ar#0".into());
        assert!(a.pages.is_loading("info:ar"));
        let mut ui = sim((800.0, 700.0), modal(&a, "ar", modal::ARTIST));
        assert!(ui.find("No artist biography is available.").is_err());
    }

    #[test]
    fn quick_search_shows_loading_skeleton_and_hover_cover_play() {
        let mut a = App::default();
        a.modal = Some(("".into(), modal::QUICK));
        a.search.quick = Some("miles".into());
        a.pages.pending.insert("search:miles#0".into());
        assert!(a.pages.is_loading("search:miles"));
        let mut ui = sim((800.0, 700.0), modal(&a, "", modal::QUICK));
        assert!(ui.find("No results found").is_err());
        drop(ui);

        a.pages.pending.remove("search:miles#0");
        a.search.quick = Some(String::new());
        let album = Album {
            id: "al1".into(),
            name: "Blue".into(),
            ..Default::default()
        };
        a.pages.put(
            "home".into(),
            Arc::new([vec![album], vec![], vec![], vec![]]),
        );
        a.hover = Some("quick:0".into());
        let mut ui = sim((800.0, 700.0), modal(&a, "", modal::QUICK));
        let _ = ui
            .click(icon::PLAY.to_string())
            .expect("hover play overlay");
        let msgs: Vec<_> = ui.into_messages().collect();
        assert_eq!(
            msgs.len(),
            1,
            "clicking cover_play should not also open row"
        );
        for m in msgs {
            let _ = a.update(m);
        }
        assert!(a.modal.is_none());
        assert!(a.hover.is_none());
    }
}
