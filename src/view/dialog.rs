use super::*;
use iced::widget::column;

pub(super) fn modal<'a>(app: &'a App, id: &str, kind: u8) -> El<'a> {
    let pl = app.playlist(id);
    let action = |label: &'static str, bg: [Color; 3], fg: Color, x: u16, m: Option<Message>| {
        let b = button(bold(label, 16.0)).style(theme::solid(bg, fg));
        let b = b.padding([14, x]).on_press_maybe(m.clone());
        focusable(b, m, 500.0, Some("layer"))
    };
    let shut = |b: Btn<'a, Message>| {
        let m = Some(Message::MenuClose);
        focusable(b.on_press(Message::MenuClose), m, 16.0, Some("layer"))
    };
    let close = shut(tool_btn(i(i::X, 20.0), Message::MenuClose));
    let style = fill(theme::MENU, 8.0);
    if kind == 8 {
        let rows = pages::quick(app);
        let shut = |m: Message| {
            task(move |a| {
                let close = a.update(Message::MenuClose);
                close.chain(a.update(m.clone()))
            })
        };
        let pick = rows
            .get(app.quick_at)
            .map(|(_, f)| [f.6.clone(), f.7.clone()]);
        let open = task(move |a| {
            let mods = crate::app::MODS.load(std::sync::atomic::Ordering::Relaxed);
            let shift = iced::keyboard::Modifiers::from_bits_truncate(mods).shift();
            let m = pick.clone().map(|p| p[usize::from(shift)].clone());
            let close = a.update(Message::MenuClose);
            close.chain(iced::Task::batch(m.map(|m| a.update(m))))
        });
        let dark = move |t: &iced::Theme, s| iced::widget::text_input::Style {
            value: BG,
            icon: BG,
            placeholder: color!(0x6a6a6a),
            selection: BG.scale_alpha(0.2),
            ..theme::input([TEXT; 2], [theme::CLEAR; 2], [0.0; 2], 24.0)(t, s)
        };
        let q = app.quick.as_deref().unwrap_or("");
        let field = text_input("What do you want to play?", q).id("layer");
        let field = field.icon(theme::glass(24.0, 12.0)).style(dark).size(16);
        let field = field.padding(iced::Padding::new(13.0).left(13.0));
        let field = field.line_height(text::LineHeight::Absolute(22.0.into()));
        let field = field.on_input(|v| task(move |a| a.type_search(v.clone(), 2, false)));
        let field = field.on_submit(open).font(theme::fw(Medium));
        let hint = |keys: &[&str], label| -> El<'a> {
            let keys = keys.iter().map(|k| caps(k, 12.0, SUB).into());
            row![
                Row::with_children(keys).spacing(4),
                txt(label, 12.0).color(SUB)
            ]
            .spacing(4)
            .align_y(Center)
            .into()
        };
        let hints = row![
            hint(&["\u{2191}", "\u{2193}"], "Navigate"),
            container(hint(&["Enter"], "Open")).center_x(Fill),
            hint(&["Shift", "Enter"], "Play"),
        ];
        let list = rows.into_iter().enumerate().map(|(n, ((k, _), f))| {
            let (cid, name, line, _, _, live, nav, ..) = f;
            let fg = [TEXT, ACCENT][usize::from(live)];
            let by = line.split_once(pages::DOT).map_or("", |x| x.1);
            let tag = ["Artist", "Album", "Track", "Playlist"][k];
            let tw = 675.0 - 17.0 - 40.0 - 16.0 - 100.0;
            let by = (!by.is_empty()).then(|| {
                theme::ell(by.to_owned(), tw, 14.0, iced::font::Weight::Normal).color(SUB)
            });
            let text = column![theme::ell(name, tw, 16.0, Medium).color(fg)].push(by);
            let tag = container(txt(tag, 14.0).color(SUB)).padding([4, 8]);
            let tag = tag.style(fill(theme::tint(0.1), 4.0));
            let line = row![cover(app, cid, 40.0, k == 0), text.width(Fill), tag];
            let line = line.spacing(16).align_y(Center).height(Fill);
            let on = theme::tint([0.0, 0.1][usize::from(n == app.quick_at)]);
            let b = button(line).padding([0, 17]).width(675).height(64);
            let b = b.style(theme::btn(
                [on, theme::tint(0.1), theme::tint(0.1)],
                [TEXT; 3],
                4.0,
            ));
            b.on_press(shut(nav)).into()
        });
        let list = scroll(Column::with_children(list).width(706)).id("quick list");
        let top = column![field, container(hints).padding([0, 16])].spacing(16);
        let top = container(top).padding(padding::right(16));
        let body = column![top, list.height(Fill)].spacing(16);
        let body = container(body.padding(iced::Padding::new(16.0).right(0).bottom(0)));
        let body = body
            .width(722)
            .height((app.view_size().1 - 64.0).min(800.0));
        return body.style(fill(color!(0x181818), 8.0)).into();
    }
    if kind == 3 {
        let caps = |id: &str| {
            let c = crate::app::key_label(app.binding(id));
            caps(if c.is_empty() { "Not set" } else { &c }, 16.0, TEXT)
        };
        let line = |k: &crate::app::KeyAction| -> El<'a> {
            let what = txt(k.1, 16.0).width(Fill);
            row![what, caps(k.0)].align_y(Center).height(32).into()
        };
        let mut keys = crate::app::KEYS.iter();
        let groups = crate::app::KEY_GROUPS.iter().map(|&(name, n)| {
            let rows = Column::with_children(keys.by_ref().take(n).map(line));
            column![bold(name, 24.0), rows.spacing(16)]
                .spacing(16)
                .into()
        });
        let list = Column::with_children(groups).spacing(24);
        let list = scroll(list.padding(padding::right(16))).height(Fill);
        let head = row![bold("Keyboard Shortcuts", 32.0)];
        let hint = row![
            txt("Press", 16.0),
            caps("shortcuts"),
            txt("to open or close this dialog.", 16.0)
        ];
        let top = column![
            head.align_y(Center).height(42),
            hint.spacing(6).align_y(Center)
        ]
        .spacing(12);
        let top = container(top).padding(iced::Padding::new(24.0).top(23).bottom(18));
        let list = container(list).padding(iced::Padding::new(24.0).top(22));
        let x = shut(tool_btn(i(i::X, 32.0), Message::MenuClose));
        let x = container(x).align_right(Fill);
        let x = x.padding(iced::Padding::ZERO.top(16).right(17));
        let body = stack![column![top, pages::rule(), list], x];
        let h = (app.view_size().1 - 218.0).max(300.0);
        let body = container(body).width(500).height(h);
        return body.style(fill(ELEVATED, 4.0)).into();
    }
    if kind == 6 {
        let Some((a, _)) = app.data::<(Artist, Vec<crate::api::Album>)>(&format!("artist:{id}"))
        else {
            return Space::new().into();
        };
        let bio = app.data::<crate::api::Info>(&format!("info:{id}"));
        let bio = bio.map_or(String::new(), |i| pages::plain(&i.biography));
        let pic = app
            .covers
            .get(&format!("b18:{}", app.artist_cover(id)), 640);
        let pic = pic.map(|h| {
            let img = image(h).width(Fill).height(432);
            let img = img.border_radius(iced::border::Radius::new(8.0).bottom(0.0));
            img.content_fit(iced::ContentFit::Fill)
        });
        let dark = BG.scale_alpha(0.7);
        let x = theme::sq(i(i::X, 16.0).center(), 32.0);
        let x = shut(x.style(theme::solid([dark, BG.scale_alpha(0.8), dark], TEXT)));
        let top = stack![
            container(pic).width(Fill).height(432),
            container(x).align_right(Fill).padding(16)
        ];
        let stats = [
            (a.album_count, "Albums"),
            (a.song_count, "Songs"),
            (a.play_count, "Plays"),
        ];
        let stats = stats
            .into_iter()
            .filter(|s| s.0 > 0)
            .map(|(n, l)| column![bold(fmt_n(n as usize), 32.0), sub(l, 14.0)].into());
        let stats = Column::with_children(stats).spacing(40);
        let body = row![stats.width(180), sub(bio, 16.0).width(Fill)].padding(40);
        let body = scroll(column![top, body]);
        let h = app.view_size().1 * 0.7;
        let body = container(body).width(768).height(h);
        return body.style(fill(theme::PANEL, 8.0)).into();
    }
    if kind == 5 {
        let key = format!("song:{id}");
        let v = app.data::<serde_json::Value>(&key);
        let val = |k: &str| -> Option<String> {
            let x = v?.get(k)?;
            let s = match k {
                "size" => format!("{:.1} MB", x.as_f64()? / 1e6),
                "duration" => fmt_dur(x.as_f64()? as f32),
                "created" | "played" => pages::date(x.as_str()?, false),
                "playCount" => {
                    let local = app.plays.get(id).copied().unwrap_or(0) as u64;
                    fmt_n(local.max(x.as_u64()?) as usize)
                }
                "displayAlbumArtist" if v?.get("displayArtist") == Some(x) => return None,
                _ => x.as_str().map_or_else(|| x.to_string(), String::from),
            };
            let unit = match k {
                "bitRate" => " kbps",
                "samplingRate" => " Hz",
                "bitDepth" => " bits",
                "trackGain" | "albumGain" => " dB",
                _ => "",
            };
            (!s.is_empty() && s != "0").then(|| s + unit)
        };
        let groups = "Artist:Artist displayArtist,Album artist displayAlbumArtist;\
            Composition & Lyrics:Composer displayComposer;\
            Your listening:Plays playCount,Last played played,Added created;\
            Song:Album album,Genre genre,Year year,Disc discNumber,Track track,\
            Duration duration,BPM bpm,Comment comment;\
            File:Format suffix,Bit rate bitRate,Sample rate samplingRate,\
            Bit depth bitDepth,Channels channelCount,Size size,\
            Track gain trackGain,Album gain albumGain,Path path";
        let groups = groups.split(';').filter_map(|g| {
            let (name, fields) = g.split_once(':').expect("name and fields");
            let rows: Vec<El> = fields
                .split(',')
                .filter_map(|f| {
                    let (label, k) = f.rsplit_once(' ').expect("label and key");
                    let t = txt(val(k)?, 16.0).wrapping(text::Wrapping::WordOrGlyph);
                    Some(column![t, sub(label, 14.0)].spacing(2).into())
                })
                .collect();
            let rows = (!rows.is_empty()).then(|| Column::with_children(rows));
            rows.map(|r| column![bold(name, 20.0), r.spacing(16)].spacing(16).into())
        });
        let note = match app.data::<String>(&key) {
            Some(e) => Some(sub(e.clone(), 14.0)),
            None => v.is_none().then(|| sub("Loading the song details.", 14.0)),
        };
        let list = Column::with_children(groups).push(note).spacing(32);
        let list = scroll(list.padding([24, 24]).width(Fill)).height(Fill);
        let title = v.and_then(|v| v["title"].as_str()).unwrap_or_default();
        let head = row![bold("Song details", 24.0).width(Fill), close].align_y(Center);
        let head = column![head, theme::ell(title, 392.0, 16.0, Bold)];
        let body = column![container(head).padding(24), pages::rule(), list];
        let body = container(body).width(440).height(542);
        return body.style(fill(theme::PANEL, 8.0)).into();
    }
    if [2, 4, 7].contains(&kind) {
        let name = pl.map_or("", |p| p.name.as_str());
        let b = theme::fw(Bold);
        let red = [color!(0xe91429), color!(0xd81326), color!(0xa60e1d)];
        let green = [ACCENT, color!(0x3be477), color!(0x1abc54)];
        let n = app.queue.len();
        let no = ("Cancel", Message::MenuClose);
        let (title, no, label, ok, bg, fg, spans) = match (kind, &app.held) {
            (7, Some(Message::PlAdd(pid, ids))) => {
                let have = app.data::<(Playlist, Vec<Song>)>(&format!("playlist:{pid}"));
                let have = have.map_or(&[][..], |p| &p.1[..]);
                let new = ids.iter().filter(|id| !have.iter().any(|s| &s.id == *id));
                let new: Vec<_> = new.cloned().collect();
                let (some, yes, ok, text) = match new.is_empty() {
                    true => ("Add anyway", "Don't add", Message::MenuClose, "This is"),
                    false => (
                        "Add all",
                        "Add new ones",
                        Message::PlAdd(pid.clone(), new),
                        "Some of these are",
                    ),
                };
                (
                    "Already added",
                    (some, Message::Confirm),
                    yes,
                    ok,
                    green,
                    BG,
                    vec![
                        text::Span::new(format!("{text} already in the playlist ")),
                        text::Span::new(name).font(b),
                        text::Span::new("."),
                    ],
                )
            }
            (2, _) => (
                "Delete from Your Library?",
                no,
                "Delete",
                Message::PlDel(id.into()),
                red,
                TEXT,
                vec![
                    text::Span::new("This will delete "),
                    text::Span::new(name).font(b),
                    text::Span::new(" from "),
                    text::Span::new("Your Library.").font(b),
                ],
            ),
            _ => (
                "Replace the queue?",
                no,
                "Replace",
                Message::Confirm,
                green,
                BG,
                vec![text::Span::new(format!(
                    "This removes the {n} songs that are in the queue now."
                ))],
            ),
        };
        let msg = text::Rich::<(), Message>::with_spans(spans)
            .size(14)
            .color(BG);
        let cancel = action(no.0, [theme::CLEAR; 3], BG, 0, Some(no.1));
        let ok = action(label, bg, fg, 32, Some(ok));
        let buttons = row![Space::new().width(Fill), cancel, ok].spacing(16);
        let buttons = buttons.align_y(Center).padding(padding::top(24));
        let title = bold(title, 24.0).color(BG);
        let body = column![title, msg, buttons].spacing(8);
        let body = body.width(420).padding(32);
        return container(body).style(fill(TEXT, 8.0)).into();
    }
    let name = app.new_pl.trim().to_string();
    let editor = app.new_pl_desc.as_ref().expect("an open editor");
    let (named, desc) = (!name.is_empty(), editor.text().trim().to_string());
    let public = app.new_pl_public;
    let ok = named.then(|| Message::Edit(id.into(), name, desc, public));
    let edge = color!(0x535353);
    let field = theme::input([theme::MENU_HOVER; 2], [edge; 2], [0.0, 1.0], 4.0);
    let name = text_input("Add a name", &app.new_pl).id("layer");
    let name = name.on_input(|v| act(move |a| a.new_pl.clone_from(&v)));
    let name = name.on_submit_maybe(ok.clone()).style(field);
    let error = (!named).then(|| txt("Enter a name.", 12.0).color(theme::ERR));
    let name = column![name.padding(11).size(14), error].spacing(6);
    let desc = text_editor(editor).id("layer");
    let desc = desc.placeholder("Add an optional description");
    let desc = desc
        .on_action(|e| {
            act(move |a| {
                let editor = a.new_pl_desc.as_mut().expect("an open editor");
                editor.perform(e.clone());
            })
        })
        .height(124)
        .padding(8)
        .size(14);
    let desc = desc.style(move |t, s| {
        let w = f32::from(u8::from(matches!(s, text_editor::Status::Focused { .. })));
        let mut st = text_editor::default(t, s);
        (st.background, st.placeholder, st.value) = (theme::MENU_HOVER.into(), SUB, TEXT);
        (st.border, st.selection) = (
            Border::default().color(edge).width(w).rounded(4.0),
            theme::tint(0.3),
        );
        st
    });
    let art = cover(app, pl.map_or("", |p| &*p.cover), 180.0, false);
    let white = [TEXT, color!(0xf0f0f0), color!(0xf0f0f0)];
    let (c, label) = [(i::GLOBE, "Make public"), (i::LOCK, "Make private")][usize::from(public)];
    let flip = act(|a| a.new_pl_public ^= true);
    let flip = theme::pill_btn(row![i(c, 16.0), bold(label, 14.0)].spacing(8), flip);
    let flip = grow(
        flip.padding(iced::Padding::new(6.0).left(11).right(15)),
        0.0,
    );
    let save = row![
        flip,
        Space::new().width(Fill),
        action("Save", white, BG, 32, ok)
    ];
    let save = save.align_y(Center);
    let head = row![bold("Edit details", 24.0).width(Fill), close].align_y(Center);
    let fields = row![art, column![name, desc].spacing(16)].spacing(16);
    let fields = fields.padding(padding::right(9));
    let body = column![
        column![head, fields].spacing(24),
        save.padding(padding::right(9))
    ];
    let body = body.spacing(8).width(524);
    let body = body.padding(iced::Padding::new(24.0).top(22).right(15));
    container(body).style(style).into()
}
