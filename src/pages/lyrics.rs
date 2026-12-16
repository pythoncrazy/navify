use super::*;
use iced::alignment::Horizontal;

pub const LYRIC_OFF: usize = usize::MAX;
pub const LYRIC_FREE: usize = usize::MAX - 1;

type LyricPlace<'a> = (&'a Lyrics, Option<usize>, bool, Option<i64>);

fn line_ms(app: &App, lyrics: &Lyrics, time: u64) -> i64 {
    let lag = (app.cfg.settings.lyrics_offset * 1000.0) as i64;
    time as i64 - lyrics.offset + lag
}

pub(super) fn lyric_place<'a>(app: &'a App, song: &Song) -> Option<LyricPlace<'a>> {
    let all = app.data::<Vec<Lyrics>>(&format!("lyrics:{}", song.id))?;
    let mut filled = all.iter().filter(|l| !l.lines.is_empty());
    let synced = filled.clone().find(|l| l.synced);
    let lyrics = synced.or_else(|| filled.next())?;
    let now = (app.pos() * 1000.0) as i64;
    let end = (song.duration * 1000.0) as i64;
    let at = |time: u64| line_ms(app, lyrics, time);
    let mut times = lyrics.lines.iter().filter_map(|(time, _)| *time);
    let synced = lyrics.synced && (end <= 0 || times.all(|t| at(t) <= end + 1000));
    let is_past = |(time, _): &(Option<u64>, String)| time.is_some_and(|t| at(t) <= now);
    let line = lyrics.lines.iter().rposition(is_past).filter(|_| synced);
    let mut rest = lyrics.lines[line.map_or(0, |n| n + 1)..].iter();
    let wait = rest.find_map(|(time, _)| *time).map(|t| at(t) - now);
    Some((lyrics, line, synced, wait))
}

pub(super) fn lyrics(app: &App) -> El<'_> {
    let Some(song) = app.current_song() else {
        let hint = sub("Play a song to see its lyrics.", 16.0);
        return container(hint).center_x(Fill).padding(80).into();
    };
    if song.url.is_empty()
        && let Some(state) = state(app, &format!("lyrics:{}", song.id))
    {
        return state;
    }
    let color = head_color(app, &song.cover);
    let background = fill(theme::limit(color, theme::DEEP), 0.0);
    let Some((lyrics, line, synced, _)) = lyric_place(app, song) else {
        let none = bold("No lyrics are available for this song.", 24.0);
        let none = container(none).center_x(Fill).padding(80);
        return none.height(app.scroll().1).style(background).into();
    };
    let settings = &app.cfg.settings;
    let aligns = [Horizontal::Left, Horizontal::Center, Horizontal::Right];
    let align = aligns[usize::from(settings.lyrics_align.min(2))];
    let width = app.pane_w();
    let scale = either(width > 1600.0, 2.0, either(width > 800.0, 1.5, 1.0));
    let (size, width) = (settings.lyrics_size * scale, (width - 128.0).min(1024.0));
    let pale = theme::pale(color);
    let is_gap = |n: usize| !synced && lyrics.lines.get(n).is_some_and(|(_, text)| text.is_empty());
    let lines = lyrics.lines.iter().enumerate().filter(|(n, _)| !is_gap(*n));
    let lines = lines.map(|(n, (time, text))| {
        let color = match line {
            _ if !synced || Some(n) == line => TEXT,
            Some(line) if n < line => pale.scale_alpha(0.5),
            _ => pale,
        };
        let words = if text.is_empty() { "\u{266a}" } else { text };
        let balanced = theme::balance(words, width, size, Bold);
        let words = bold(words, size).line_height(1.2).width(balanced);
        let first = text.chars().find(|c| c.is_alphabetic());
        let right_to_left = |c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}');
        let natural = first.is_some_and(right_to_left);
        let words = words.align_x(either(natural, text::Alignment::Default, align.into()));
        let words: El = match time.filter(|_| synced) {
            Some(time) => {
                let start = line_ms(app, lyrics, time).max(0) as f32 / 1000.0;
                link_btn(words, color, Message::Seek(start)).into()
            }
            None => words.color(color).into(),
        };
        let words = match n == line.unwrap_or(0) {
            true => container(words).id("lyric").into(),
            false => words,
        };
        container(words).padding(padding::bottom(size * either(is_gap(n + 1), 1.4, 0.6))).into()
    });
    let lines = Column::with_children(lines).width(width).align_x(align);
    let around = Padding::new(64.0).bottom(app.scroll().1 * 0.6);
    let lines = container(lines).padding(around).center_x(Fill);
    lines.style(background).into()
}

pub fn lyric_line(app: &App) -> usize {
    let follows = app.route == "lyrics" && app.cfg.settings.lyrics_follow;
    let song = app.current_song().filter(|_| follows);
    match song.and_then(|song| lyric_place(app, song)) {
        Some((_, line, true, _)) if app.lyric => line.unwrap_or(0),
        Some((_, _, true, _)) => LYRIC_FREE,
        _ => LYRIC_OFF,
    }
}

pub fn lyric_wait(app: &App) -> Option<u64> {
    let (_, line, true, Some(wait)) = lyric_place(app, app.current_song()?)? else {
        return None;
    };
    let wait = wait + 8;
    if wait > 1250 || app.route != "lyrics" {
        return Some(1000);
    }
    let next_line = line.map_or(0, |n| n + 1) as u64;
    Some(wait.max(250) as u64 & !1 | next_line & 1)
}
