use super::*;
use iced::alignment::Horizontal;

pub const LYRIC_OFF: usize = usize::MAX;
pub const LYRIC_FREE: usize = usize::MAX - 1;

pub(super) type LyricPlace<'a> = (&'a Lyrics, Option<usize>, bool, Option<i64>, i128);

pub(super) fn lyric_metrics(app: &App) -> (f32, f32, Horizontal) {
    let (s, w) = (&app.cfg.settings, app.pane_w());
    let aligns = [Horizontal::Left, Horizontal::Center, Horizontal::Right];
    let scale = either(w <= 800.0, 1.0, either(w <= 1600.0, 1.5, 2.0));
    let (size, width) = (s.lyrics_size * scale, (w - 128.0).clamp(0.0, 1024.0));
    (size, width, aligns[usize::from(s.lyrics_align.min(2))])
}

pub(super) fn lyric_place<'a>(app: &'a App, song: &Song) -> Option<LyricPlace<'a>> {
    let all = app.data::<Vec<Lyrics>>(&format!("lyrics:{}", song.id))?;
    let mut filled = all.iter().filter(|l| !l.lines.is_empty());
    let synced = filled.clone().find(|l| l.synced);
    let l = synced.or_else(|| filled.next())?;
    let ms = |secs: f32| i128::from((secs * 1000.0) as i64);
    let (now, end, off) = (ms(app.pos()), ms(song.duration), i128::from(l.offset));
    let shift = ms(app.cfg.settings.lyrics_offset) - off;
    let at = |t: u64| i128::from(t) + shift;
    let mut times = l.lines.iter().filter_map(|x| x.0);
    let synced = l.synced && (end <= 0 || times.all(|t| i128::from(t) - off <= end + 1000));
    let past = |x: &(Option<u64>, String)| x.0.is_some_and(|t| at(t) <= now);
    let last = l.lines.iter().rposition(past).filter(|_| synced);
    let mut rest = l.lines[last.map_or(0, |n| n + 1)..].iter();
    let next = rest.find_map(|x| x.0);
    let wait = next.and_then(|t| i64::try_from(at(t) - now).ok());
    let line = last.and_then(|n| l.lines.iter().position(|x| x.0 == l.lines[n].0));
    Some((l, line, synced, wait, shift))
}

pub(super) fn lyrics(app: &App) -> (El<'_>, Option<El<'_>>) {
    let Some(song) = app.current_song() else {
        let hint = note("Play a song to see its lyrics.", 16.0, 80);
        return (container(hint).center_x(Fill).into(), None);
    };
    if song.url.is_empty()
        && let Some(state) = load_state(app, &format!("lyrics:{}", song.id))
    {
        return (state, None);
    }
    let color = head_color(app, &song.cover);
    let background = fill(theme::deep(color), 0.0);
    let Some((lyrics, line, synced, _, shift)) = lyric_place(app, song) else {
        let none = bold("No lyrics are available for this song.", 24.0);
        let none = container(none).center_x(Fill).padding(80);
        return (none.height(app.scroll().1).style(background).into(), None);
    };
    let ((size, width, align), pale) = (lyric_metrics(app), theme::pale(color));
    let is_gap = |n: usize| !synced && lyrics.lines.get(n).is_some_and(|l| l.1.is_empty());
    let lines = lyrics.lines.iter().enumerate().filter(|(n, _)| !is_gap(*n));
    let now = line.map(|n| lyrics.lines[n].0);
    let lines = lines.map(|(n, (time, text))| {
        let color = match line {
            _ if !synced || now == Some(*time) => TEXT,
            Some(line) if n < line => pale.scale_alpha(0.5),
            _ => pale,
        };
        let words = either(text.is_empty(), "\u{266a}", text.as_str());
        let balanced = theme::balance(words, width, size, Bold);
        let words = bold(words, size).line_height(1.2).width(balanced);
        let first = text.chars().find(|c| c.is_alphabetic()).unwrap_or(' ') as u32;
        let rtl = matches!(first, 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff);
        let words = words.wrapping(Wrapping::WordOrGlyph);
        let words = words.align_x(either(rtl, text::Alignment::Default, align.into()));
        let words: El = match time.filter(|_| synced) {
            Some(t) => {
                let at = Some((i128::from(t) + shift).max(0) as f32 / 1000.0);
                link_btn(words, color, task(move |a| a.play_here(at))).into()
            }
            None => words.color(color).into(),
        };
        let words = match n == line.unwrap_or(0) {
            true => container(words).id("lyric").into(),
            false => words,
        };
        let space = size * either(is_gap(n + 1), 1.4, 0.6);
        container(words).padding(padding::bottom(space)).into()
    });
    let lines = column(lines).width(width).align_x(align);
    let around = Padding::new(64.0).bottom(app.scroll().1 * 0.6);
    let lines = container(lines).padding(around).center_x(Fill);
    let follow = (lyric_line(app) == LYRIC_FREE).then(|| {
        let style = theme::solid([TEXT; 3], BG);
        let act = act(|a| a.lyric = true);
        let show = press(bold("Show the current line", 14.0), [10, 20], style, act);
        let show = container(show).center_x(Fill).align_bottom(Fill);
        show.padding(24).into()
    });
    (lines.style(background).into(), follow)
}

pub fn lyric_line(app: &App) -> usize {
    let follows = app.route == "lyrics" && !app.full && app.cfg.settings.lyrics_follow;
    let song = app.current_song().filter(|_| follows);
    match song.and_then(|song| lyric_place(app, song)) {
        Some((_, _, false, ..)) | None => LYRIC_OFF,
        Some((_, line, ..)) if app.lyric => line.unwrap_or(0),
        Some(_) => LYRIC_FREE,
    }
}

pub fn lyric_wait(app: &App) -> Option<u64> {
    let (_, line, synced, wait, _) = lyric_place(app, app.current_song()?)?;
    let wait = wait.filter(|_| synced)?.saturating_add(8).max(250) as u64;
    Some(wait & !1 | line.map_or(0, |n| n + 1) as u64 & 1)
}
