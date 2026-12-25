use super::*;
use iced::widget::tooltip;
use std::ops::RangeInclusive;

const CONTROL: f32 = 271.0;
const MIN_LABEL: f32 = 160.0;
const COLUMN: f32 = 836.0;
const MARGIN: f32 = 32.0;
const FORM_WIDTH: f32 = 324.0;

pub(super) fn devices(app: &App) -> Vec<(String, String)> {
    let found = app.data::<Vec<(String, String)>>("devices");
    let found = found.into_iter().flatten().cloned();
    let default = (String::new(), "System default".into());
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
    let shown = options.iter().find(|(o, _)| saved == *o);
    let shown = shown.map(|(_, l)| l.clone());
    let labels: Vec<_> = options.iter().map(|(_, l)| l.clone()).collect();
    let select = move |l| {
        let chosen = options.iter().find(|(_, x)| *x == l);
        change(chosen.expect("an option").0.clone())
    };
    let pick = pick_list(labels, shown, select).text_size(14);
    let pick = pick.style(move |t, status| {
        let hot = status != pick_list::Status::Active;
        let color = either(hot, TEXT, SUB);
        let [idle, hover] = either(flat, [CLEAR, tint(0.0)], [ELEVATED, theme::CHIP]);
        let mut s = pick_list::default(t, status);
        (s.text_color, s.handle_color, s.placeholder_color) = (color, color, SUB);
        s.background = either(hot, hover, idle).into();
        s.border = border::rounded(either(flat, 0, 4));
        s
    });
    let pick = pick.menu_style(|t| {
        let mut s = iced::overlay::menu::default(t);
        (s.background, s.selected_background) = (theme::MENU.into(), theme::MENU_HOVER.into());
        (s.text_color, s.selected_text_color, s.border) = (TEXT, TEXT, border::rounded(4));
        s
    });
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

fn number_box<'a>(n: f32, r: RangeInclusive<f32>, unit: &str, f: fn(&mut Settings, f32)) -> El<'a> {
    let least = *r.start();
    let label = match least {
        ..0.0 => format!("{n:+.1}{unit}"),
        0.0..1.0 => format!("{n:.1}{unit}"),
        _ => format!("{n:.0}{unit}"),
    };
    let step = either(least >= 1.0, 1.0f32, 0.1);
    let slider = slider(r, n, move |n| set(f, n)).step(step);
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
            let toast = app.toast("Applied the settings from the clipboard.");
            iced::Task::batch([app.update(volume), app.settings(old), toast])
        }
        Err(e) => app.toast(&format!(
            "The clipboard does not contain Navify settings. {e}"
        )),
    }
}

pub(super) fn settings(app: &App) -> El<'_> {
    let find = app.search.page.as_deref().unwrap_or_default();
    let narrow = app.pane_w() - 2.0 * MARGIN < MIN_LABEL + CONTROL;
    let mut form = Form {
        find: find.to_lowercase(),
        section: None,
        rows: Vec::new(),
        narrow,
    };
    let s = &app.cfg.settings;
    macro_rules! opt {
        ($l:expr, $f:ident) => {
            form.line($l, theme::switch(s.$f, set(|s, v| s.$f = v, !s.$f)))
        };
        ($l:expr, $f:ident, $r:expr, $u:expr) => {
            form.line($l, number_box(s.$f, $r, $u, |s, v| s.$f = v))
        };
        ($l:expr, $f:ident, $o:expr) => {
            let b = choice_box($o, s.$f.clone(), |v| set(|s, v| s.$f = v, v.into()), false);
            form.line($l, b)
        };
    }
    form.section = Some("Playback");
    let devs = devices(app);
    let saved = devs.iter().find(|(id, _)| *id == s.device);
    let saved = saved.cloned().unwrap_or_default();
    let opts = devs.into_iter().map(|d| (d.clone(), d.1));
    let change = |v| set(use_device, v);
    form.line("Output device", choice_box(opts, saved, change, false));
    opt! { "ReplayGain", replaygain, [("off", "Off"), ("track", "Track"), ("album", "Album")] }
    opt! { "Preamp", preamp_db, -15.0..=15.0, " dB" }
    opt! { "Gain for tracks without ReplayGain", fallback_db, -15.0..=15.0, " dB" }
    opt! { "Limit the gain to stop clipping", rg_clip }
    opt! { "Crossfade", crossfade_secs, 0.0..=12.0, " s" }
    opt! { "Seek step for keys and media controls", seek_secs, 1.0..=30.0, " s" }
    opt! { "Volume step for keys and the mouse wheel", vol_step, 1.0..=25.0, "%" }
    let acts = pairs! { 0u8 => "Play now", 3 => "Add next", 2 => "Add to the end", 1 => "Shuffle" };
    opt! { "Action of the play buttons and double-click", play_mode, acts }
    form.section = Some("Queue");
    opt! { "Ask before you replace the queue", confirm_queue }
    let skip = text_input("live, remix, intro", &s.queue_skip);
    let skip = skip.on_input(|w| set(|s, w| s.queue_skip = w, w));
    let skip = skip.on_submit(Message::Noop).width(CONTROL);
    let skip = skip.style(theme::input([ELEVATED; 2], [GREY; 2], [0.0, 1.0], 4.0));
    let skip = skip.padding([7, 12]).size(14);
    form.line("Do not add songs with these words (use commas)", skip);
    form.section = Some("Streaming");
    let formats = pairs! { "" => "Original", "mp3" => "MP3", "opus" => "Opus", "aac" => "AAC" };
    opt! { "Transcode format", transcode_format, formats }
    let rate = |r| (r, either(r == 0, "No limit".into(), format!("{r} kbps")));
    opt! { "Maximum bitrate", transcode_max_bitrate, [0u32, 320, 256, 192, 128, 96].map(rate) }
    form.section = Some("Library");
    opt! { "Sync the play queue with the server", queue_sync }
    opt! { "Send played tracks to the server (scrobble)", scrobble }
    opt! { "Scrobble by", scrobble_by_time, [(false, "Part of the track"), (true, "Time played")] }
    if s.scrobble_by_time {
        opt! { "Scrobble after", scrobble_secs, 10.0..=600.0, " s" }
    } else {
        opt! { "Scrobble after", scrobble_pct, 10.0..=100.0, "%" }
    }
    form.section = Some("Display");
    opt! { "Zoom", zoom, Settings::ZOOMS.map(|z| (z, format!("{:.0}%", z * 100.0))) }
    opt! { "Show artist banners from TheAudioDB (this sends artist names to TheAudioDB)", banners }
    opt! { "Show the rating column", ratings }
    opt! { "Show the play count column", plays }
    opt! { "Smooth scrolling", smooth }
    opt! { "Scroll the lyrics with the track", lyrics_follow }
    opt! { "Search the lyrics (loads the lyrics of all songs)", lyrics_search }
    if s.lyrics_search {
        form.line(&app.lyrics.status, Space::new());
    }
    opt! { "Lyrics offset (positive shows the lines later)", lyrics_offset, -5.0..=5.0, " s" }
    opt! { "Lyrics text size in a narrow window", lyrics_size, 20.0..=48.0, " px" }
    opt! { "Lyrics alignment", lyrics_align, [(0u8, "Left"), (1, "Center"), (2, "Right")] }
    let no_host = either(app.tray_host, "", " (no system tray found)");
    opt! { format!("Keep Navify in the system tray when you close the window{no_host}"), tray }
    opt! { "Start minimized", start_min }
    opt! { "Show a notification when a new track starts", notify }
    opt! { "Keep the computer awake while music plays", awake }
    opt! { "Hide in the tray when you minimize the window", min_tray }
    form.section = Some("Keyboard shortcuts");
    for key in &crate::app::KEYS {
        let (id, recording) = (key.id, app.recording == Some(key.id));
        let keys = match crate::app::key_label(key.binding(s)) {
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
    form.section = Some("Servers");
    let pill_w = theme::width("Log out", 14.0, Bold) + 2.0 * theme::PILL_X + 16.0;
    for s in &app.cfg.servers {
        if !contains(&format!("{} {}", s.name, s.url), &form.find) {
            continue;
        }
        let active = app.cfg.active.as_ref() == Some(&s.id);
        let room = (app.pane_w() - 2.0 * MARGIN).min(COLUMN) - either(active, pill_w, 0.0);
        let addr = ell(format!("{}{DOT}{}", s.user, s.url), room, 14.0, Normal).color(SUB);
        let info = down![2; ell(&*s.name, room, 14.0, Medium), addr];
        let out = active.then(|| pill("Log out", Message::LogOut));
        form.push(across![0; info.width(Fill), out].height(56));
    }
    form.section = Some("Storage");
    let mb = |b: u64| b as f32 / 1_048_576.0;
    let disk = mb(app.data::<u64>("disk").copied().unwrap_or(0));
    let mem = mb(app.covers.bytes() as u64);
    let cache = format!("{disk:.1} MB on disk, {mem:.1} MB in memory");
    let clear = pill("Clear", task(App::clear_cache));
    form.line("Cover cache", across![16; sub(cache, 14.0), clear]);
    let copy = task(|a| {
        let json = serde_json::to_string_pretty(&a.cfg.settings).expect("settings are JSON");
        let toast = a.toast("Copied the settings to the clipboard.");
        iced::Task::batch([iced::clipboard::write(json), toast])
    });
    let apply = |text: Option<String>| task(move |a| apply_settings(a, text.clone()));
    let paste = task(move |_| iced::clipboard::read().map(apply));
    let label = "Copy the settings to the clipboard, or paste them";
    form.line(label, across![8; pill("Copy", copy), pill("Paste", paste)]);
    form.section = Some("About");
    form.line("Version", sub(env!("CARGO_PKG_VERSION"), 14.0));
    let search = |open| {
        let btn = icon_btn(icon::SEARCH, 16.0, open);
        tip(btn, "Search settings", tooltip::Position::Bottom)
    };
    let search = find_box(app, "Search settings", "setfind", 240.0, search);
    let title = row![bold("Settings", 32.0), horizontal(), search].spacing(8);
    let none = form.rows.is_empty().then(|| {
        let none = format!("No settings match \"{find}\"");
        note(none, 16.0, padding::top(PAD))
    });
    let body = down![0; title.height(59)].extend(form.rows).push(none);
    let body = container(body.max_width(COLUMN)).padding(MARGIN);
    body.center_x(Fill).into()
}

fn login_field<'a>(
    l: &'static str,
    v: &str,
    id: &'static str,
    f: fn(&mut Login, String),
) -> El<'a> {
    let field = text_input("", v).id(id).secure(l == "Password");
    let field = field.on_input(move |t| act(move |a| f(&mut a.login, t.clone())));
    let style = theme::input([theme::PANEL; 2], [theme::FIELD, TEXT], [1.0, 2.0], 4.0);
    let field = field.on_submit(task(App::submit_login)).style(style);
    let field = field.padding(13).size(16);
    down![8; bold(l, 14.0), field.line_height(theme::line_height(20.0))].into()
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
        focus_btn(remember, flip(), 4.0, false), focus_btn(submit_btn, submit, 500.0, false)
    ];
    let has_servers = !app.cfg.servers.is_empty();
    let servers = app.cfg.servers.iter().map(|s| {
        let id = s.id.clone();
        let drop = task(move |a| iced::Task::batch([a.drop_server(id.clone()), a.persist()]));
        let drop_btn = focus_btn(icon_btn(icon::X, 14.0, None), drop, 14.0, false);
        let face = avatar(&s.user, 40.0).into();
        let line = media(face, &s.name, &s.user, FORM_WIDTH - 120.0, TEXT);
        let row = press(line.push(drop_btn), 8, theme::track(), None);
        let pick = Message::UseServer(s.id.clone());
        focus_btn(row.width(Fill), pick, 4.0, false)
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
