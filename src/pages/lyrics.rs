use super::*;

pub(super) fn lyrics(app: &App) -> El<'_> {
    let Some(song) = app.current_song() else {
        let t = sub("Play a song to see its lyrics.", 16.0);
        return container(t).center_x(Fill).padding(80).into();
    };
    let key = format!("lyrics:{}", song.id);
    if song.url.is_empty()
        && let Some(s) = state(app, &key)
    {
        return s;
    }
    let bg = head_color(app, &song.cover);
    let (next, low) = (theme::pale(bg), theme::limit(bg, theme::DEEP));
    let bg = fill(low, 0.0);
    let Some((l, cur, synced, _)) = lyric_at(app, song) else {
        let t = bold("No lyrics are available for this song.", 24.0);
        let t = container(t).center_x(Fill).padding(80);
        return t.height(app.scroll().1).style(bg).into();
    };
    let lag = (app.cfg.settings.lyrics_offset * 1000.0) as i64;
    let at = |t: u64| t as i64 - l.offset + lag;
    use iced::alignment::Horizontal as H;
    let align = [H::Left, H::Center, H::Right][usize::from(app.cfg.settings.lyrics_align.min(2))];
    let room = app.pane_w();
    let size = usize::from(room > 800.0) + usize::from(room > 1600.0);
    let size = app.cfg.settings.lyrics_size * [1.0, 1.5, 2.0][size];
    let room = (room - 128.0).min(1024.0);
    let gap = |n: usize| !synced && l.lines.get(n).is_some_and(|x| x.1.is_empty());
    let lines = l.lines.iter().enumerate().filter(|x| !gap(x.0));
    let lines = lines.map(|(n, (t, line))| -> El<'_> {
        let fg = match n {
            _ if !synced || Some(n) == cur => TEXT,
            n if cur.is_some_and(|c| n < c) => next.scale_alpha(0.5),
            _ => next,
        };
        let words = if line.is_empty() { "\u{266a}" } else { line };
        let w = theme::balance(words, room, size, Bold);
        let mut words = bold(words, size).line_height(1.2).width(w);
        let first = line.chars().find(|c| c.is_alphabetic());
        let rtl = |c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}');
        if !first.is_some_and(rtl) {
            words = words.align_x(align);
        }
        let el: El<'_> = match t {
            Some(t) if synced => {
                let seek = Message::Seek(at(*t).max(0) as f32 / 1000.0);
                link_btn(words, fg, seek).into()
            }
            _ => words.color(fg).into(),
        };
        let el = match n == cur.unwrap_or(0) {
            true => container(el).id("lyric").into(),
            false => el,
        };
        let below = size * [0.6, 1.4][usize::from(gap(n + 1))];
        container(el).padding(padding::bottom(below)).into()
    });
    let col = Column::with_children(lines);
    let col = col.width(room).align_x(align);
    let pad = Padding::new(64.0).bottom(app.scroll().1 * 0.6);
    container(col).padding(pad).center_x(Fill).style(bg).into()
}

pub fn lyric_line(app: &App) -> usize {
    let follow = app.route == "lyrics" && app.cfg.settings.lyrics_follow;
    let lyr = app.current_song().filter(|_| follow);
    let lyr = lyr.and_then(|s| lyric_at(app, s)).filter(|x| x.2);
    match (lyr, app.lyric) {
        (Some((_, i, _, _)), true) => i.unwrap_or(0),
        (Some(_), false) => usize::MAX - 1,
        _ => usize::MAX,
    }
}

pub fn lyric_wait(app: &App) -> Option<u64> {
    let (_, cur, true, Some(rem)) = lyric_at(app, app.current_song()?)? else {
        return None;
    };
    Some(match rem + 8 {
        r if r > 1250 || app.route != "lyrics" => 1000,
        r => (r.max(250) as u64 & !1) | (cur.map_or(0, |i| i + 1) as u64 & 1),
    })
}

pub(super) fn lyric_at<'a>(
    app: &'a App,
    song: &Song,
) -> Option<(&'a Lyrics, Option<usize>, bool, Option<i64>)> {
    let all = app.data::<Vec<Lyrics>>(&format!("lyrics:{}", song.id))?;
    let any = |synced: bool| {
        all.iter()
            .find(move |l| !l.lines.is_empty() && l.synced >= synced)
    };
    let l = any(true).or_else(|| any(false))?;
    let ms = (app.pos() * 1000.0) as i64;
    let end = (song.duration * 1000.0) as i64;
    let lag = (app.cfg.settings.lyrics_offset * 1000.0) as i64;
    let at = |t: u64| t as i64 - l.offset + lag;
    let mut times = l.lines.iter().filter_map(|x| x.0);
    let fits = times.all(|t| at(t) <= end + 1000);
    let synced = l.synced && (end <= 0 || fits);
    let past = |x: &(Option<u64>, String)| x.0.is_some_and(|t| at(t) <= ms);
    let cur = l.lines.iter().rposition(past).filter(|_| synced);
    let next = l.lines[cur.map_or(0, |i| i + 1)..].iter().find_map(|x| x.0);
    let next = next.map(|t| at(t) - ms);
    Some((l, cur, synced, next))
}
