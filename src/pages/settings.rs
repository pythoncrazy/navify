use std::borrow::Cow;
use std::ops::RangeInclusive;

use iced::widget::column;

use super::*;

pub(super) fn devices(app: &App) -> Vec<(String, String)> {
    let found = app.data::<Vec<(String, String)>>("devices");
    let default = (String::new(), "System default".into());
    let found = found.into_iter().flatten().cloned();
    std::iter::once(default).chain(found).collect()
}

fn choice_box<'a, T: Clone + Send + Sync + 'static>(
    options: impl IntoIterator<Item = (T, impl Into<String>)>,
    saved: impl PartialEq<T>,
    change: fn(&mut Settings, T),
) -> El<'a> {
    let options = options
        .into_iter()
        .map(|(option, label)| (option, label.into()));
    let options: Vec<(T, String)> = options.collect();
    let shown = options.iter().find(|(option, _)| saved == *option);
    let shown = shown.map(|(_, label)| label.clone());
    let labels: Vec<_> = options.iter().map(|(_, label)| label.clone()).collect();
    let select = move |label| {
        let chosen = options.iter().find(|(_, l)| *l == label);
        set(change, chosen.expect("an option").0.clone())
    };
    let arrow = pick_list::Icon {
        font: theme::LUCIDE,
        code_point: icon::DOWN,
        size: Some(16.into()),
        line_height: Default::default(),
        shaping: Default::default(),
    };
    pick_list(labels, shown, select)
        .placeholder("The saved value is not available")
        .text_size(14)
        .padding(Padding::from([7, 12]).left(16))
        .handle(pick_list::Handle::Static(arrow))
        .width(271)
        .style(theme::pick(false))
        .menu_style(theme::pick_menu)
        .into()
}

fn number_box<'a>(
    number: f32,
    range: RangeInclusive<f32>,
    unit: &str,
    change: fn(&mut Settings, f32),
) -> El<'a> {
    let least = *range.start();
    let label = match least {
        ..0.0 => format!("{number:+.1}{unit}"),
        0.0..1.0 => format!("{number:.1}{unit}"),
        _ => format!("{number:.0}{unit}"),
    };
    let slider = slider(range, number, move |number| set(change, number))
        .step(if least >= 1.0 { 1.0 } else { 0.1f32 })
        .width(200)
        .style(theme::seek);
    let label = sub(label, 14.0).width(56).align_x(Right);
    row![slider, label].spacing(12).align_y(Center).into()
}

struct Form<'a> {
    find: String,
    section: Option<&'static str>,
    rows: Vec<El<'a>>,
}

impl<'a> Form<'a> {
    fn push(&mut self, row: impl Into<El<'a>>) {
        self.rows.extend(self.section.take().map(|title| {
            let title = bold(title, 16.0).line_height(theme::line_height(22.0));
            let around = padding::top(PAD - 4.0).bottom(4);
            container(title).padding(around).into()
        }));
        self.rows.push(row.into());
    }

    fn line(&mut self, label: impl Into<Cow<'a, str>>, control: impl Into<El<'a>>) {
        let label = label.into();
        if contains(&label, &self.find) {
            let label = sub(label, 14.0).width(Fill).height(24).align_y(Center);
            let line = row![label, control.into()].align_y(Center);
            self.push(line.padding([4, 0]));
        }
    }
}

fn copy_settings() -> Message {
    task(|a| {
        let settings = serde_json::to_string_pretty(&a.cfg.settings);
        iced::Task::batch([
            iced::clipboard::write(settings.expect("settings are JSON")),
            a.toast("Copied the settings to the clipboard."),
        ])
    })
}

fn parse_settings(text: &str, old: &Settings) -> Result<Settings, String> {
    use serde_json::{Map, Value, from_str, from_value, to_value};
    let known = to_value(old).expect("settings are JSON");
    let new: Map<String, Value> = from_str(text).map_err(|e| e.to_string())?;
    if !new.keys().any(|key| known.get(key).is_some()) {
        return Err("The text has no known setting.".into());
    }
    let mut new: Settings = from_value(new.into()).map_err(|e| e.to_string())?;
    new.check()?;
    (new.window, new.device) = (old.window, old.device.clone());
    Ok(new)
}

fn paste_settings() -> Message {
    let apply = |text: Option<String>| {
        task(move |a| {
            let text = text.as_deref().unwrap_or_default();
            match parse_settings(text, &a.cfg.settings) {
                Ok(new) => {
                    a.volume = new.volume;
                    let old = std::mem::replace(&mut a.cfg.settings, new);
                    iced::Task::batch([
                        a.settings(old),
                        a.toast("Applied the settings from the clipboard."),
                    ])
                }
                Err(error) => a.toast(&format!(
                    "The clipboard does not contain Navify settings. {error}"
                )),
            }
        })
    };
    task(move |_| iced::clipboard::read().map(apply))
}

fn shortcut_btn<'a>(app: &App, id: &'static str) -> El<'a> {
    let recording = app.recording == Some(id);
    let keys = crate::app::key_label(app.binding(id));
    let label = match keys.is_empty() {
        _ if recording => "Press a key".into(),
        true => "Not set".into(),
        false => keys,
    };
    let style = match recording {
        true => theme::solid([ACCENT; 3], BG),
        false => theme::solid([ELEVATED, theme::MENU_HOVER, theme::MENU_HOVER], TEXT),
    };
    button(bold(label, 12.0))
        .padding([6, 12])
        .style(style)
        .on_press(act(move |a| a.recording = (!recording).then_some(id)))
        .into()
}

pub(super) fn settings(app: &App) -> El<'_> {
    const FORMATS: [(&str, &str); 4] = [
        ("", "Original"),
        ("mp3", "MP3"),
        ("opus", "Opus"),
        ("aac", "AAC"),
    ];
    const PLAY_MODES: [(u8, &str); 4] = [
        (0, "Play now"),
        (3, "Add next"),
        (2, "Add to the end"),
        (1, "Shuffle"),
    ];
    const GAINS: [(&str, &str); 3] = [("off", "Off"), ("track", "Track"), ("album", "Album")];
    const ALIGNS: [(u8, &str); 3] = [(0, "Left"), (1, "Center"), (2, "Right")];
    let settings = &app.cfg.settings;
    let find = app.pl_find.as_deref().unwrap_or_default().to_lowercase();
    let mut form = Form {
        find,
        section: None,
        rows: Vec::new(),
    };
    macro_rules! number {
        ($label:expr, $field:ident, $range:expr, $unit:expr) => {
            let number = number_box(settings.$field, $range, $unit, |s, v| s.$field = v);
            form.line($label, number)
        };
    }
    macro_rules! choice {
        ($label:expr, $field:ident, $options:expr) => {
            let saved = settings.$field.clone();
            form.line(
                $label,
                choice_box($options, saved, |s, v| s.$field = v.into()),
            )
        };
    }
    macro_rules! toggle {
        ($label:expr, $field:ident) => {
            let flip = set(|s, on| s.$field = on, !settings.$field);
            form.line($label, theme::switch(settings.$field, flip))
        };
    }

    form.section = Some("Playback");
    choice!("Output device", device, devices(app));
    choice!("ReplayGain", replaygain, GAINS);
    number!("Preamp", preamp_db, -15.0..=15.0, " dB");
    let label = "Gain for tracks without ReplayGain";
    number!(label, fallback_db, -15.0..=15.0, " dB");
    toggle!("Limit the gain to stop clipping", rg_clip);
    number!("Crossfade", crossfade_secs, 0.0..=12.0, " s");
    let label = "Seek step for keys and media controls";
    number!(label, seek_secs, 1.0..=30.0, " s");
    let label = "Volume step for keys and the mouse wheel";
    number!(label, vol_step, 1.0..=25.0, "%");
    let label = "Action of the play buttons and double-click";
    choice!(label, play_mode, PLAY_MODES);

    form.section = Some("Queue");
    toggle!("Ask before you replace the queue", confirm_queue);
    let skip = text_input("live, remix, intro", &settings.queue_skip)
        .on_input(|words| set(|s, words| s.queue_skip = words, words))
        .on_submit(Message::Noop)
        .width(271)
        .style(theme::input([ELEVATED; 2], [GREY; 2], [0.0, 1.0], 4.0))
        .padding([7, 12])
        .size(14);
    form.line("Do not add songs with these words (use commas)", skip);

    form.section = Some("Streaming");
    choice!("Transcode format", transcode_format, FORMATS);
    let rates = [0u32, 320, 256, 192, 128, 96].map(|rate| match rate {
        0 => (rate, "No limit".into()),
        _ => (rate, format!("{rate} kbps")),
    });
    choice!("Maximum bitrate", transcode_max_bitrate, rates);

    form.section = Some("Library");
    toggle!("Sync the play queue with the server", queue_sync);
    toggle!("Send played tracks to the server (scrobble)", scrobble);
    let units = [(false, "Part of the track"), (true, "Time played")];
    choice!("Scrobble by", scrobble_by_time, units);
    if settings.scrobble_by_time {
        number!("Scrobble after", scrobble_secs, 10.0..=600.0, " s");
    } else {
        number!("Scrobble after", scrobble_pct, 10.0..=100.0, "%");
    }

    form.section = Some("Display");
    let zooms = Settings::ZOOMS.map(|zoom| (zoom, format!("{:.0}%", zoom * 100.0)));
    choice!("Zoom", zoom, zooms);
    let label = "Show artist banners from TheAudioDB (this sends artist names to TheAudioDB)";
    toggle!(label, banners);
    toggle!("Show the rating column", ratings);
    toggle!("Show the play count column", plays);
    toggle!("Smooth scrolling", smooth);
    toggle!("Scroll the lyrics with the track", lyrics_follow);
    let label = "Lyrics offset (positive shows the lines later)";
    number!(label, lyrics_offset, -5.0..=5.0, " s");
    let label = "Lyrics text size in a narrow window";
    number!(label, lyrics_size, 20.0..=48.0, " px");
    choice!("Lyrics alignment", lyrics_align, ALIGNS);
    let label = "Keep Navify in the system tray when you close the window";
    let label = match app.tray_host {
        true => label.into(),
        false => format!("{label} (no system tray found)"),
    };
    toggle!(label, tray);
    toggle!("Start minimized", start_min);
    toggle!("Show a notification when a new track starts", notify);
    toggle!("Keep the computer awake while music plays", awake);
    toggle!("Hide in the tray when you minimize the window", min_tray);

    form.section = Some("Keyboard shortcuts");
    for &(id, label, ..) in &crate::app::KEYS {
        form.line(label, shortcut_btn(app, id));
    }
    let reset = pill("Reset", set(|s, ()| s.keys.clear(), ()));
    form.line("Use the default shortcuts", reset);

    form.section = Some("Servers");
    for server in &app.cfg.servers {
        if !contains(&format!("{} {}", server.name, server.url), &form.find) {
            continue;
        }
        let address = format!("{}{DOT}{}", server.user, server.url);
        let info = column![txt(&server.name, 14.0), sub(address, 14.0)];
        let is_active = app.cfg.active.as_ref() == Some(&server.id);
        let log_out = is_active.then(|| pill("Log out", Message::LogOut));
        let line = row![info.spacing(2).width(Fill), log_out];
        form.push(line.align_y(Center).height(56));
    }

    form.section = Some("Storage");
    let megabytes = |bytes: u64| bytes as f32 / 1_048_576.0;
    let disk = megabytes(app.data::<u64>("disk").copied().unwrap_or(0));
    let memory = megabytes(app.covers.bytes as u64);
    let cache = sub(
        format!("{disk:.1} MB on disk, {memory:.1} MB in memory"),
        14.0,
    );
    let cache = row![cache, pill("Clear", Message::ClearCache)];
    form.line("Cover cache", cache.spacing(16).align_y(Center));
    let share = row![
        pill("Copy", copy_settings()),
        pill("Paste", paste_settings())
    ];
    let label = "Copy the settings to the clipboard, or paste them";
    form.line(label, share.spacing(8));

    form.section = Some("About");
    form.line("Version", sub(env!("CARGO_PKG_VERSION"), 14.0));

    let search = |open| {
        let open = icon_btn(icon::SEARCH, 16.0, open);
        tip(open, "Search settings", tooltip::Position::Bottom)
    };
    let search = find_box(app, "Search settings", "setfind", 240.0, search);
    let title = row![bold("Settings", 32.0), spring(), search];
    let title = container(title.height(55)).padding(padding::bottom(4));
    let none = form.rows.is_empty().then(|| {
        let none = sub(format!("No settings match \"{}\"", form.find), 16.0);
        container(none).padding(padding::top(PAD))
    });
    let body = column![title].extend(form.rows).push(none).max_width(836);
    container(body).padding(32).center_x(Fill).into()
}

const FORM_WIDTH: f32 = 324.0;

fn login_field<'a>(
    label: &'static str,
    content: &str,
    id: &'static str,
    change: fn(&mut Login, String),
) -> El<'a> {
    let shades = [theme::PANEL; 2];
    let field = text_input("", content)
        .id(id)
        .on_input(move |text| act(move |a| change(&mut a.login, text.clone())))
        .on_submit(Message::LSubmit)
        .secure(label == "Password")
        .style(theme::input(shades, [theme::FIELD, TEXT], [1.0, 2.0], 4.0))
        .padding(13)
        .size(16)
        .line_height(theme::line_height(20.0));
    column![bold(label, 14.0), field].spacing(8).into()
}

fn saved_servers(app: &App) -> Column<'_, Message> {
    let servers = app.cfg.servers.iter().map(|server| {
        let drop = Message::DropServer(server.id.clone());
        let drop_btn = icon_btn(icon::X, 14.0, drop.clone());
        let drop_btn = focusable(drop_btn, Some(drop), 14.0, None);
        let face = avatar(&server.user, 40.0).into();
        let line = media(face, &server.name, &server.user, FORM_WIDTH - 120.0, TEXT);
        let pick = Message::UseServer(server.id.clone());
        let server = button(line.push(drop_btn))
            .padding(8)
            .width(Fill)
            .style(theme::track(0.0))
            .on_press(pick.clone());
        focusable(server, Some(pick), 4.0, None)
    });
    let servers = column![bold("Saved servers", 14.0)].extend(servers);
    servers.spacing(4).width(FORM_WIDTH)
}

pub fn login(app: &App) -> El<'_> {
    let login = &app.login;
    let error = (!login.error.is_empty()).then(|| {
        let error = row![icon(icon::X, 16.0), txt(&login.error, 14.0)].spacing(12);
        let error = container(error.align_y(Center)).padding(12);
        error.width(Fill).style(fill(theme::RED, 4.0))
    });
    let flip = || act(|a| a.login.remember = !a.login.remember);
    let remember = row![
        theme::switch(login.remember, flip()),
        txt("Remember password", 14.0)
    ];
    let remember = btn(remember.spacing(12).align_y(Center), flip());
    let submit = (!login.busy).then_some(Message::LSubmit);
    let label = bold(if login.busy { "Wait…" } else { "Log In" }, 16.0);
    let submit_btn = button(label.color(BG).center().width(Fill))
        .style(theme::accent)
        .width(Fill)
        .padding(14)
        .on_press_maybe(submit.clone());
    let form = column![
        login_field("Server address", &login.url, "login0", |l, v| l.url = v),
        login_field("Username", &login.user, "login1", |l, v| l.user = v),
        login_field("Password", &login.pass, "login2", |l, v| l.pass = v),
        focusable(remember, Some(flip()), 4.0, None),
        focusable(submit_btn, submit, 500.0, None),
    ];
    let has_servers = !app.cfg.servers.is_empty();
    let title = bold("Log in to navify", 48.0).line_height(1.1);
    let card = column![
        container(icon(icon::MUSIC, 36.0)).padding(8),
        title.align_x(Center),
        error,
        has_servers.then(|| saved_servers(app)),
        has_servers.then(rule),
        form.spacing(16).width(FORM_WIDTH)
    ];
    let width = (app.view_size().0 - 64.0).clamp(FORM_WIDTH + 64.0, 734.0);
    let card = container(card.spacing(32).align_x(Center))
        .padding([40, 32])
        .width(width)
        .center_x(Fill)
        .max_width(734)
        .style(fill(theme::PANEL, 8.0));
    let page = container(card).center_x(Fill).padding(32);
    let stops = [(0.0, color!(0x2a2a2a)), (1.0, BG)];
    back(&stops, None, scroll(page).height(Fill))
}
