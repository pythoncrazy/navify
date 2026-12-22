use super::*;
use iced::widget::tooltip;
use std::ops::RangeInclusive;

const CONTROL: f32 = 271.0;
const MIN_LABEL: f32 = 160.0;
const COLUMN: f32 = 836.0;
const MARGIN: f32 = 32.0;

pub(super) fn devices(app: &App) -> Vec<(String, String)> {
    let found = app.data::<Vec<(String, String)>>("devices");
    let default = (String::new(), "System default".into());
    let found = found.into_iter().flatten().cloned();
    std::iter::once(default).chain(found).collect()
}

pub(super) fn use_device(s: &mut Settings, (id, name): (String, String)) {
    (s.device, s.device_name) = (id, name);
}

pub(super) fn choice_box<'a, T: Clone + 'a, L: ToString + PartialEq + Clone + 'a>(
    options: impl IntoIterator<Item = (T, L)>,
    saved: impl PartialEq<T>,
    change: impl Fn(T) -> Message + 'a,
    flat: bool,
) -> El<'a> {
    let options: Vec<_> = options.into_iter().collect();
    let shown = options.iter().find(|(option, _)| saved == *option);
    let shown = shown.map(|(_, label)| label.clone());
    let labels: Vec<_> = options.iter().map(|(_, label)| label.clone()).collect();
    let select = move |label| {
        let chosen = options.iter().find(|(_, l)| *l == label);
        change(chosen.expect("an option").0.clone())
    };
    let pick = pick_list(labels, shown, select).text_size(14);
    let pick = pick.style(theme::pick(flat)).menu_style(theme::pick_menu);
    if flat {
        return wrap(pick.padding([8, 12]), Mode::Pick);
    }
    let arrow = pick_list::Icon {
        font: theme::LUCIDE,
        code_point: icon::DOWN,
        size: Some(16.into()),
        line_height: Default::default(),
        shaping: Default::default(),
    };
    let pick = pick.handle(pick_list::Handle::Static(arrow));
    let pick = pick.placeholder("The saved value is not available");
    let pick = pick.padding(Padding::from([7, 12]).left(16));
    wrap(pick.width(CONTROL), Mode::Pick)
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
    let slider = slider(range, number, move |number| set(change, number));
    let slider = slider.step(either(least >= 1.0, 1.0f32, 0.1));
    let slider = slider.width(200).style(theme::seek);
    across![12; slider, sub(label, 14.0).width(56).align_x(Right)].into()
}

struct Form<'a> {
    find: String,
    section: Option<&'static str>,
    rows: Vec<El<'a>>,
    narrow: bool,
}

impl<'a> Form<'a> {
    fn push(&mut self, row: impl Into<El<'a>>) {
        self.rows.extend(self.section.take().map(|title| {
            let title = bold(title, 16.0).line_height(theme::line_height(22.0));
            let title = container(title).padding(padding::top(PAD - 4.0).bottom(4));
            title.into()
        }));
        self.rows.push(row.into());
    }
    fn line(&mut self, label: impl Into<Cow<'a, str>>, control: impl Into<El<'a>>) {
        let label = label.into();
        if contains(&label, &self.find) {
            let (label, control) = (sub(label, 14.0).width(Fill), control.into());
            let line: El = match self.narrow {
                true => down![8; label, control].into(),
                false => across![0; label, control, Space::new().height(24)].into(),
            };
            self.push(container(line).padding([4, 0]));
        }
    }
}

pub fn parse_settings(text: &str, old: &Settings) -> Result<Settings, String> {
    use serde_json::{Map, Value, from_str, to_value};
    let Value::Object(mut known) = to_value(old).expect("settings are JSON") else {
        unreachable!("settings are a JSON object")
    };
    let new: Map<String, Value> = from_str(text).map_err(|e| e.to_string())?;
    if !new.keys().any(|key| known.contains_key(key)) {
        return Err("The text has no known setting.".into());
    }
    known.extend(new);
    let mut new = crate::config::renamed_keys(Value::from(known)).map_err(|e| e.to_string())?;
    new.check()?;
    let keys = &crate::app::KEYS;
    let combo = |k: &crate::app::KeyAction| k.binding(&new);
    let mut used = std::collections::HashSet::with_capacity(keys.len());
    let mut combos = keys.iter().map(combo).filter(|c| !c.is_empty());
    let unknown = new.keys.keys().any(|id| keys.iter().all(|k| k.id != id));
    if unknown || combos.any(|c| crate::app::fixed(c) || !used.insert(c)) {
        return Err("Two shortcuts use the same keys, or a shortcut is not known or fixed.".into());
    }
    (new.window, new.maximized) = (old.window, old.maximized);
    (new.shuffle, new.repeat) = (old.shuffle, old.repeat);
    (new.device, new.device_name) = (old.device.clone(), old.device_name.clone());
    Ok(new)
}

pub fn apply_settings(app: &mut App, text: Option<String>) -> iced::Task<Message> {
    match parse_settings(&text.unwrap_or_default(), &app.cfg.settings) {
        Ok(new) => {
            let volume = Message::Volume(new.volume);
            let old = std::mem::replace(&mut app.cfg.settings, new);
            let save = app.settings(old);
            let toast = app.toast("Applied the settings from the clipboard.");
            iced::Task::batch([app.update(volume), save, toast])
        }
        Err(error) => app.toast(&format!(
            "The clipboard does not contain Navify settings. {error}"
        )),
    }
}

pub(super) fn settings(app: &App) -> El<'_> {
    let find = app.search.page.as_deref().unwrap_or_default();
    let mut form = Form {
        find: find.to_lowercase(),
        section: None,
        rows: Vec::new(),
        narrow: app.pane_w() - 2.0 * MARGIN < MIN_LABEL + CONTROL,
    };
    option_lines(app, &mut form);
    shortcut_lines(app, &mut form);
    server_lines(app, &mut form);
    storage_lines(app, &mut form);
    form.section = Some("About");
    form.line("Version", sub(env!("CARGO_PKG_VERSION"), 14.0));
    let search = |open| {
        let open = icon_btn(icon::SEARCH, 16.0, open);
        tip(open, "Search settings", tooltip::Position::Bottom)
    };
    let search = find_box(app, "Search settings", "setfind", 240.0, search);
    let title = row![bold("Settings", 32.0), horizontal(), search]
        .spacing(8)
        .height(59);
    let none = form.rows.is_empty().then(|| {
        let none = format!("No settings match \"{find}\"");
        note(none, 16.0, padding::top(PAD))
    });
    let body = down![0; title].extend(form.rows).push(none);
    container(body.max_width(COLUMN))
        .padding(MARGIN)
        .center_x(Fill)
        .into()
}

fn option_lines<'a>(app: &'a App, form: &mut Form<'a>) {
    let settings = &app.cfg.settings;
    macro_rules! number {
        ($label:expr, $field:ident, $range:expr, $unit:expr) => {
            let number = number_box(settings.$field, $range, $unit, |s, v| s.$field = v);
            form.line($label, number)
        };
    }
    macro_rules! choice {
        ($label:expr, $field:ident, $options:expr) => {
            let saved = settings.$field.clone();
            let change = choice_box(
                $options,
                saved,
                |v| set(|s, v| s.$field = v.into(), v),
                false,
            );
            form.line($label, change)
        };
    }
    macro_rules! toggle {
        ($label:expr, $field:ident) => {
            let flip = set(|s, on| s.$field = on, !settings.$field);
            form.line($label, theme::switch(settings.$field, flip))
        };
    }

    form.section = Some("Playback");
    let devices = devices(app);
    let saved = devices.iter().find(|(id, _)| *id == settings.device);
    let saved = saved.cloned().unwrap_or_default();
    let options = devices.into_iter().map(|device| (device.clone(), device.1));
    let change = |v| set(use_device, v);
    form.line("Output device", choice_box(options, saved, change, false));
    choice! { "ReplayGain", replaygain, [("off", "Off"), ("track", "Track"), ("album", "Album")] }
    number! { "Preamp", preamp_db, -15.0..=15.0, " dB" }
    number! { "Gain for tracks without ReplayGain", fallback_db, -15.0..=15.0, " dB" }
    toggle! { "Limit the gain to stop clipping", rg_clip }
    number! { "Crossfade", crossfade_secs, 0.0..=12.0, " s" }
    number! { "Seek step for keys and media controls", seek_secs, 1.0..=30.0, " s" }
    number! { "Volume step for keys and the mouse wheel", vol_step, 1.0..=25.0, "%" }
    let acts = pairs! { 0u8 => "Play now", 3 => "Add next", 2 => "Add to the end", 1 => "Shuffle" };
    choice! { "Action of the play buttons and double-click", play_mode, acts }

    form.section = Some("Queue");
    toggle! { "Ask before you replace the queue", confirm_queue }
    let skip = text_input("live, remix, intro", &settings.queue_skip);
    let skip = skip.on_input(|words| set(|s, words| s.queue_skip = words, words));
    let skip = skip.on_submit(Message::Noop).width(CONTROL);
    let skip = skip.style(theme::input([ELEVATED; 2], [GREY; 2], [0.0, 1.0], 4.0));
    let skip = skip.padding([7, 12]).size(14);
    form.line("Do not add songs with these words (use commas)", skip);

    form.section = Some("Streaming");
    let formats = pairs! { "" => "Original", "mp3" => "MP3", "opus" => "Opus", "aac" => "AAC" };
    choice! { "Transcode format", transcode_format, formats }
    let label = |rate| either(rate == 0, "No limit".into(), format!("{rate} kbps"));
    let rates = [0u32, 320, 256, 192, 128, 96].map(|rate| (rate, label(rate)));
    choice! { "Maximum bitrate", transcode_max_bitrate, rates }

    form.section = Some("Library");
    toggle! { "Sync the play queue with the server", queue_sync }
    toggle! { "Send played tracks to the server (scrobble)", scrobble }
    let units = [(false, "Part of the track"), (true, "Time played")];
    choice! { "Scrobble by", scrobble_by_time, units }
    if settings.scrobble_by_time {
        number! { "Scrobble after", scrobble_secs, 10.0..=600.0, " s" }
    } else {
        number! { "Scrobble after", scrobble_pct, 10.0..=100.0, "%" }
    }

    form.section = Some("Display");
    let zooms = Settings::ZOOMS.map(|zoom| (zoom, format!("{:.0}%", zoom * 100.0)));
    choice! { "Zoom", zoom, zooms }
    toggle! { "Show artist banners from TheAudioDB (this sends artist names to TheAudioDB)", banners }
    toggle! { "Show the rating column", ratings }
    toggle! { "Show the play count column", plays }
    toggle! { "Smooth scrolling", smooth }
    toggle! { "Scroll the lyrics with the track", lyrics_follow }
    toggle! { "Search the lyrics (loads the lyrics of all songs)", lyrics_search }
    if settings.lyrics_search {
        form.line(&app.lyrics.status, Space::new());
    }
    number! { "Lyrics offset (positive shows the lines later)", lyrics_offset, -5.0..=5.0, " s" }
    number! { "Lyrics text size in a narrow window", lyrics_size, 20.0..=48.0, " px" }
    choice! { "Lyrics alignment", lyrics_align, [(0u8, "Left"), (1, "Center"), (2, "Right")] }
    let no_host = either(app.tray_host, "", " (no system tray found)");
    toggle! { format!("Keep Navify in the system tray when you close the window{no_host}"), tray }
    toggle! { "Start minimized", start_min }
    toggle! { "Show a notification when a new track starts", notify }
    toggle! { "Keep the computer awake while music plays", awake }
    toggle! { "Hide in the tray when you minimize the window", min_tray }
}

fn shortcut_lines<'a>(app: &'a App, form: &mut Form<'a>) {
    form.section = Some("Keyboard shortcuts");
    for key in &crate::app::KEYS {
        let id = key.id;
        let recording = app.recording == Some(id);
        let keys = match crate::app::key_label(key.binding(&app.cfg.settings)) {
            _ if recording => "Press a key".into(),
            keys if keys.is_empty() => "Not set".into(),
            keys => keys,
        };
        let shades = [ELEVATED, theme::MENU_HOVER, theme::MENU_HOVER];
        let shades = either(recording, [ACCENT; 3], shades);
        let style = theme::solid(shades, either(recording, BG, TEXT));
        let record = act(move |a| a.recording = (!recording).then_some(id));
        form.line(key.label, press(bold(keys, 12.0), [6, 12], style, record));
    }
    let reset = pill("Reset", set(|s, ()| s.keys.clear(), ()));
    form.line("Use the default shortcuts", reset);
}

fn server_lines<'a>(app: &'a App, form: &mut Form<'a>) {
    form.section = Some("Servers");
    for server in &app.cfg.servers {
        if !contains(&format!("{} {}", server.name, server.url), &form.find) {
            continue;
        }
        let is_active = app.cfg.active.as_ref() == Some(&server.id);
        let pill_w = theme::width("Log out", 14.0, Bold) + 2.0 * theme::PILL_X + 16.0;
        let room = (app.pane_w() - 2.0 * MARGIN).min(COLUMN) - either(is_active, pill_w, 0.0);
        let address = format!("{}{DOT}{}", server.user, server.url);
        let address = ell(address, room, 14.0, Normal).color(SUB);
        let info = down![2; ell(&*server.name, room, 14.0, Medium), address];
        let log_out = is_active.then(|| pill("Log out", Message::LogOut));
        form.push(across![0; info.width(Fill), log_out].height(56));
    }
}

fn storage_lines<'a>(app: &'a App, form: &mut Form<'a>) {
    form.section = Some("Storage");
    let megabytes = |bytes: u64| bytes as f32 / 1_048_576.0;
    let disk = megabytes(app.data::<u64>("disk").copied().unwrap_or(0));
    let memory = megabytes(app.covers.bytes() as u64);
    let cache = format!("{disk:.1} MB on disk, {memory:.1} MB in memory");
    let cache = across![16; sub(cache, 14.0), pill("Clear", task(App::clear_cache))];
    form.line("Cover cache", cache);
    let copy = task(|a| {
        let settings = serde_json::to_string_pretty(&a.cfg.settings);
        let copy = iced::clipboard::write(settings.expect("settings are JSON"));
        iced::Task::batch([copy, a.toast("Copied the settings to the clipboard.")])
    });
    let apply = |text: Option<String>| task(move |a| apply_settings(a, text.clone()));
    let paste = task(move |_| iced::clipboard::read().map(apply));
    let label = "Copy the settings to the clipboard, or paste them";
    form.line(label, across![8; pill("Copy", copy), pill("Paste", paste)]);
}

const FORM_WIDTH: f32 = 324.0;

fn login_field<'a>(
    label: &'static str,
    content: &str,
    id: &'static str,
    change: fn(&mut Login, String),
) -> El<'a> {
    let shades = [theme::PANEL; 2];
    let field = text_input("", content).id(id);
    let field = field.on_input(move |text| act(move |a| change(&mut a.login, text.clone())));
    let field = field.on_submit(task(App::submit_login));
    let field = field.secure(label == "Password");
    let field = field.style(theme::input(shades, [theme::FIELD, TEXT], [1.0, 2.0], 4.0));
    let field = field.padding(13).size(16);
    down![8; bold(label, 14.0), field.line_height(theme::line_height(20.0))].into()
}

pub fn login(app: &App) -> El<'_> {
    let login = &app.login;
    let error = (!login.error.is_empty()).then(|| {
        let error = across![12; icon(icon::X, 16.0), txt(&login.error, 14.0)];
        let error = container(error).padding(12).width(Fill);
        error.style(fill(theme::RED, 4.0))
    });
    let flip = || act(|a| a.login.remember = !a.login.remember);
    let switch = theme::switch(login.remember, flip());
    let remember = btn(across![12; switch, txt("Remember password", 14.0)], None);
    let submit = (!login.busy).then(|| task(App::submit_login));
    let label = bold(either(login.busy, "Wait…", "Log In"), 16.0);
    let label = label.color(BG).center().width(Fill);
    let submit_btn = press(label, 14, theme::accent(1.0), None).width(Fill);
    let form = down![16;
        login_field("Server address", &login.url, "login0", |l, v| l.url = v),
        login_field("Username", &login.user, "login1", |l, v| l.user = v),
        login_field("Password", &login.pass, "login2", |l, v| l.pass = v),
        focus_btn(remember, flip(), 4.0), focus_btn(submit_btn, submit, 500.0)
    ];
    let has_servers = !app.cfg.servers.is_empty();
    let servers = app.cfg.servers.iter().map(|server| {
        let id = server.id.clone();
        let drop = task(move |a| iced::Task::batch([a.drop_server(id.clone()), a.persist()]));
        let drop_btn = focus_btn(icon_btn(icon::X, 14.0, None), drop, 14.0);
        let face = avatar(&server.user, 40.0).into();
        let line = media(face, &server.name, &server.user, FORM_WIDTH - 120.0, TEXT);
        let pick = Message::UseServer(server.id.clone());
        let server = press(line.push(drop_btn), 8, theme::track(), None);
        focus_btn(server.width(Fill), pick, 4.0)
    });
    let servers = down![0; bold("Saved servers", 14.0)].extend(servers);
    let servers = has_servers.then(|| servers.spacing(4).width(FORM_WIDTH));
    let title = bold("Log in to navify", 48.0).line_height(1.1);
    let card = down![0;
        container(icon(icon::MUSIC, 36.0)).padding(8), title.align_x(Center), error,
        servers, has_servers.then(rule), form.width(FORM_WIDTH)
    ];
    let width = (app.view_size().0 - 64.0).clamp(FORM_WIDTH + 64.0, 734.0);
    let card = container(card.spacing(32).align_x(Center)).padding([40, 32]);
    let card = card.width(width).center_x(Fill).max_width(734);
    let card = card.style(fill(theme::PANEL, 8.0));
    let page = scroll(container(card).center_x(Fill).padding(32)).height(Fill);
    back(&[(0.0, theme::CHIP), (1.0, BG)], None, page)
}
