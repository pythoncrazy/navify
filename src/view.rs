use self::wrap::{Mode, Wrap};
use iced::font::Weight::{Black, Bold, Medium, Normal};
use iced::mouse::{Interaction, ScrollDelta};
use iced::widget::tooltip::Position::{Bottom, Left, Right, Top};
use iced::widget::{
    Column, Row, Scrollable, Space, button, column, container, hover, image, mouse_area, row,
    scrollable, slider, stack, text, text_editor, text_input, tooltip,
};
use iced::{Background, Border, Center, Color, Element, Fill, FillPortion, color, padding};
use std::borrow::Cow;

use crate::api::{Artist, Playlist, Song};
use crate::app::{App, Lib, MenuKind, Message, act, contains, set, task};
use crate::pages;
use crate::theme::{
    self, ACCENT, BG, Btn, CHIP, ELEVATED, SUB, TEXT, Txt, bold, fill, icon as i, sub, txt,
};

mod dialog;
mod library;
mod player;
mod wrap;

use {dialog::*, library::*, player::*};

pub const SCROLL: &str = "main-scroll";
pub const SONGS_BG: Color = color!(0x006450);
pub type El<'a> = Element<'a, Message>;

static CAPS: std::sync::LazyLock<[image::Handle; 4]> = std::sync::LazyLock::new(|| {
    [(0, 0), (15, 0), (0, 15), (15, 15)].map(|(fx, fy)| {
        let px = (0..256).flat_map(|i: u32| {
            let (x, y) = ((i % 16).abs_diff(fx) as f32, (i / 16).abs_diff(fy) as f32);
            let d = |a: f32, s: u32| 15.875 - a - s as f32 / 4.0;
            let out = (0..16).filter(|s| d(x, s % 4).hypot(d(y, s / 4)) > 16.0);
            [0, 0, 0, (out.count() * 255 / 16) as u8]
        });
        image::Handle::from_rgba(16, 16, px.collect::<Vec<u8>>())
    })
});

static GLOW: std::sync::LazyLock<image::Handle> = std::sync::LazyLock::new(|| {
    let erf = |x: f32| {
        let (x2, a) = (x * x, 0.147);
        x.signum() * (1.0 - (-x2 * (1.2732 + a * x2) / (1.0 + a * x2)).exp()).sqrt()
    };
    let soft = |d: f32| (erf((116.0 - d) / 42.43) + erf((116.0 + d) / 42.43)) / 2.0;
    let px = (0..352 * 352).flat_map(|i: u32| {
        let [x, y] = [i % 352, i / 352].map(|v| v as f32 - 175.5);
        let a = f32::from(x.abs().max(y.abs()) > 115.0) * 127.5 * soft(x) * soft(y - 4.0);
        [0, 0, 0, a.round() as u8]
    });
    image::Handle::from_rgba(352, 352, px.collect::<Vec<u8>>())
});

pub fn btn<'a>(c: impl Into<El<'a>>, msg: Message) -> Btn<'a, Message> {
    theme::link_btn(c, TEXT, msg)
}

pub fn go(kind: &str, id: &str) -> Message {
    match id.is_empty() {
        true => Message::Noop,
        false => Message::Nav(format!("{kind}:{id}")),
    }
}

pub fn icon_btn<'a>(c: char, size: f32, msg: Message) -> Btn<'a, Message> {
    let b = theme::sq(i(c, size).center(), size * 2.0);
    b.on_press(msg).style(theme::link(SUB))
}

pub fn tool_btn<'a>(glyph: Txt<'a>, msg: Message) -> Btn<'a, Message> {
    let b = theme::sq(glyph.center(), 32.0);
    b.on_press(msg).style(theme::link(SUB))
}

pub fn picker<'a>(app: &App, k: MenuKind, label: &'a str, glyph: char) -> Btn<'a, Message> {
    let fg = [SUB, TEXT][usize::from(app.menu_is(&k))];
    let r = row![txt(label, 14.0).font(theme::fw(Normal)), i(glyph, 16.0)].spacing(8);
    theme::link_btn(r.align_y(Center), fg, Message::Menu(Box::new(k)))
}

fn wrap<'a>(el: impl Into<El<'a>>, mode: Mode<'a>) -> El<'a> {
    Element::new(Wrap {
        el: el.into(),
        mode,
    })
}

pub fn focusable<'a>(
    c: impl Into<El<'a>>,
    msg: Option<Message>,
    radius: f32,
    id: Option<&'static str>,
) -> El<'a> {
    let id = id.map(iced::advanced::widget::Id::from);
    wrap(c, Mode::Focus(msg, radius, id))
}

pub fn live<'a>(
    clock: Box<dyn Fn() -> f32>,
    run: bool,
    build: impl Fn(f32) -> El<'a> + 'a,
) -> El<'a> {
    let p = clock();
    wrap(build(p), Mode::Live(clock, Box::new(build), run, p))
}

pub fn smooth(c: El<'_>, on: bool, lyr: usize, load: bool) -> El<'_> {
    wrap(c, Mode::Root(on, lyr, load))
}

pub fn scroll<'a>(c: impl Into<El<'a>>) -> Scrollable<'a, Message> {
    scrollable(wrap(c, Mode::Pane)).style(theme::scroll)
}

pub fn hov<'a>(
    m: iced::widget::MouseArea<'a, Message>,
    tag: String,
    back: Option<&'static str>,
) -> iced::widget::MouseArea<'a, Message> {
    let t = tag.clone();
    m.on_enter(act(move |a| a.hover = Some(tag.clone())))
        .on_exit(act(move |a| {
            a.hover = a.hover.take().filter(|h| *h != t).or(back.map(Into::into))
        }))
}

pub fn album_of(s: &Song) -> Message {
    match s.url.is_empty() {
        true => go("album", &s.album_id),
        false => Message::Nav("radio".into()),
    }
}

pub fn shade<'a>(g: char, r: f32, m: Message) -> El<'a> {
    let top = container(i(g, 20.0).color(TEXT)).center(48);
    let top = button(top.style(fill(BG.scale_alpha(0.5), r))).padding(0);
    top.style(theme::link(TEXT)).on_press(m).into()
}

pub fn grow<'a>(c: impl Into<El<'a>>, shadow: f32) -> El<'a> {
    wrap(c, Mode::Grow(shadow))
}

pub fn glow<'a>(c: impl Into<El<'a>>) -> El<'a> {
    wrap(c, Mode::Glow)
}

pub fn pill<'a>(label: impl Into<El<'a>>, m: Message) -> El<'a> {
    grow(theme::pill_btn(label, m), 0.0)
}

pub fn rise<'a>(on: bool, build: impl Fn(f32) -> El<'a> + 'a) -> El<'a> {
    wrap(build(0.0), Mode::Rise(Box::new(build), on))
}

pub fn vgap<'a>(c: impl Into<El<'a>>, lo: usize) -> El<'a> {
    wrap(c, Mode::Gap(lo))
}

pub fn turned<'a>(c: impl Into<El<'a>>, h: image::Handle, px: f32) -> El<'a> {
    wrap(c, Mode::Turned(h, px))
}

pub fn back<'a>(stops: &[(f32, Color)], h: f32, c: impl Into<El<'a>>) -> El<'a> {
    wrap(c, Mode::Bands(stops.to_vec(), h))
}

pub fn bands<'a>(stops: &[(f32, Color)]) -> El<'a> {
    back(stops, 0.0, Space::new().width(Fill).height(Fill))
}

pub fn art<'a>(px: f32, glyph: Txt<'a>, bg: impl Into<Background>) -> El<'a> {
    let r = if px < 100.0 { 4.0 } else { 6.0 };
    let g = container(glyph.size(px * 0.38).center()).center(px);
    g.style(fill(bg.into(), r)).into()
}

pub fn cover(app: &App, id: &str, px: f32, round: bool) -> El<'static> {
    let r = [[6.0, 4.0][usize::from(px < 100.0)], px / 2.0][usize::from(round)];
    let Some(h) = app.image(id, app.bucket(px)) else {
        let g = i([i::MUSIC, i::USER][usize::from(round)], px * 0.38).color(SUB);
        let g = container(g.center()).center(px);
        return g.style(fill(ELEVATED, r)).into();
    };
    let img = image(h).width(px).height(px).border_radius(r);
    img.content_fit(iced::ContentFit::Cover).into()
}

pub fn liked_art<'a>(px: f32) -> El<'a> {
    let g = iced::gradient::Linear::new(2.4).add_stop(0.0, color!(0x450af5));
    let heart = theme::filled(theme::fill::HEART, 0.0).color(TEXT);
    art(px, heart, g.add_stop(1.0, color!(0xc4efd9)))
}

pub fn media<'a>(
    art: El<'a>,
    title: &'a str,
    sub: impl Into<Cow<'a, str>>,
    w: f32,
    fg: Color,
) -> Row<'a, Message> {
    let (title, sub) = (theme::ell(title, w, 16.0, Medium).color(fg), sub.into());
    let sub = (!sub.is_empty()).then(|| theme::ell(sub, w, 14.0, Normal).color(SUB));
    let lines = column![title].push(sub);
    let r = row![art, lines.spacing(2).width(Fill)];
    r.spacing(12).align_y(Center)
}

pub fn artists_line<'a>(artists: &'a [Artist], size: f32, w: f32, fg: Color) -> El<'a> {
    let mut left = w;
    let mut r = Row::new();
    for (n, a) in artists.iter().enumerate() {
        if left < size {
            break;
        }
        let name: Cow<'a, str> = match n {
            0 => (&*a.name).into(),
            _ => format!(", {}", a.name).into(),
        };
        let full = theme::width(&name, size, Normal);
        let x = [0.0, theme::width(", ", size, Normal)][usize::from(n > 0)];
        let t = theme::ell(name, left, size, Normal);
        let line = full.min(left) - x;
        left -= [0.0, full][usize::from(n + 1 < artists.len())];
        r = r.push(match a.id.is_empty() {
            true => El::from(t.color(fg)),
            false => theme::underline(theme::link_btn(t, fg, go("artist", &a.id)), x, line, size),
        });
    }
    r.into()
}

pub fn byline<'a>(s: &'a Song, w: f32, fg: Color) -> El<'a> {
    let tag = s.explicit.then(|| {
        let e = container(bold("E", 10.0).color(BG)).center(16);
        e.style(fill(SUB, 2.0))
    });
    let w = w - [0.0, 20.0][usize::from(s.explicit)];
    let names = artists_line(&s.artists, 14.0, w, fg);
    row![tag, names].spacing(4).align_y(Center).into()
}

pub fn fmt_dur(s: f32) -> String {
    let s = s as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

pub fn fmt_n(n: usize) -> String {
    let s = n.to_string();
    let comma = |i: usize| (i > 0 && (s.len() - i).is_multiple_of(3)).then_some(',');
    let digits = s.chars().enumerate();
    let digits = digits.flat_map(|(i, c)| comma(i).into_iter().chain([c]));
    digits.collect()
}

pub fn fmt_long(s: f32) -> String {
    match s as u64 {
        s @ 3600.. => format!("{} hr {} min", s / 3600, s % 3600 / 60),
        s @ 60.. => format!("{} min {} sec", s / 60, s % 60),
        s => format!("{s} sec"),
    }
}

fn caps<'a>(combo: &str, size: f32, color: Color) -> Row<'a, Message> {
    let edge = iced::border::rounded(4).color(color!(0x7c7c7c)).width(1);
    let cap = |k: &str| -> El<'a> {
        let k = container(txt(k.to_string(), size).color(color)).padding([0, 6]);
        k.center_y(size * 1.75)
            .style(move |_| container::Style::default().border(edge))
            .into()
    };
    Row::with_children(combo.split('+').map(cap)).spacing(4)
}

pub fn tip<'a>(
    c: impl Into<El<'a>>,
    label: impl text::IntoFragment<'a>,
    at: tooltip::Position,
) -> El<'a> {
    let label = txt(label, 14.0).line_height(text::LineHeight::Absolute(20.0.into()));
    let body = container(label).padding([4, 8]);
    let body = body.style(fill(theme::MENU, 4.0));
    let delay = std::time::Duration::from_millis(200);
    tooltip(c, body, at).gap(8).padding(0).delay(delay).into()
}

fn top_bar(app: &App) -> El<'_> {
    let nav = |c: char, on: bool, label: &'static str, m: Message| {
        let b = theme::sq(i(c, 24.0).center(), 32.0);
        let b = b.style(theme::link(if on { SUB } else { theme::DIM }));
        tip(b.on_press_maybe(on.then_some(m)), label, Bottom)
    };
    let user = app.session.as_ref().map_or("", |s| s.server.user.as_str());
    let avatar = button(pages::avatar(user, 32.0)).padding(8);
    let avatar = avatar.style(theme::round(ELEVATED));
    let home = match app.route == "home" {
        true => i(i::HOME_ON, 24.0).color(TEXT),
        false => i(i::HOME, 24.0),
    };
    let idle = [ELEVATED, CHIP][usize::from(app.hover.as_deref() == Some("search"))];
    let style = theme::input([idle, CHIP], [BG, TEXT], [0.0, 2.0], 500.0);
    let hint = "What do you want to play?";
    let search = text_input(hint, &app.search_q);
    let search = search
        .id("search")
        .on_input(|v| task(move |a| a.type_search(v.clone(), 0, false)));
    let search = search.on_submit(task(|a| a.update(Message::Search(a.search_q.clone()))));
    let search = search.style(style).icon(theme::glass(24.0, 12.0));
    let search = search.width(474).size(16).font(theme::fw(Medium));
    let search = search.padding(iced::Padding::new(13.0).left(12.0).right(100.0));
    let search = search.line_height(text::LineHeight::Absolute(22.0.into()));
    let on = app.route == "search" && app.search_q.is_empty();
    let here = app.route.starts_with("search");
    let to_search = Message::Nav("search".into());
    let browse = match here || !app.search_q.is_empty() {
        true => Message::Noop,
        false => to_search.clone(),
    };
    let clear = Message::Search(String::new());
    let x = (!app.search_q.is_empty())
        .then(|| tip(icon_btn(i::X, 20.0, clear.clone()), "Clear", Bottom));
    let bar = theme::block(1, 25, theme::DIM, 0.0);
    let all = match on {
        true => i(i::BROWSE_ON, 24.0),
        false => i(i::BROWSE, 24.0),
    };
    let all = button(all).padding(0);
    let all = all.style(theme::link([SUB, TEXT][usize::from(on)]));
    let all = all.on_press(if here { clear } else { to_search });
    let all = tip(all, "Browse", Bottom);
    let tail = row![x, bar, all].spacing(12).align_y(Center);
    let tail = container(tail).padding(padding::right(16));
    let tail = tail.align_right(474).center_y(48);
    let search = stack![mouse_area(search).on_release(browse)].push(tail);
    let search = search.clip(true);
    let keys = (app.search_q.is_empty() && !app.binding("search").is_empty())
        .then(|| caps(&crate::app::key_label(app.binding("search")), 14.0, SUB));
    let x = 62.0 + theme::width(hint, 16.0, Medium);
    let keys = container(keys).padding(padding::left(x)).center_y(48);
    let search = hover(search, keys);
    let search = hov(mouse_area(search), "search".into(), None);
    let fwd = app.hi + 1 < app.history.len();
    let settings = Message::Nav("settings".into());
    let menu = Message::Menu(Box::new(MenuKind::User));
    let right = row![
        tip(icon_btn(i::SETTINGS, 18.0, settings), "Settings", Bottom),
        tip(avatar.on_press(menu), user, Bottom),
    ];
    let back = nav(i::LEFT, app.hi > 0, "Go back", Message::Back);
    let right = container(right.spacing(8).align_y(Center)).align_right(Fill);
    let left = row![back, nav(i::RIGHT, fwd, "Go forward", Message::Fwd)];
    let home = button(container(home.center()).center(48)).padding(0);
    let home = home.style(theme::round(ELEVATED));
    let home = tip(home.on_press(Message::Nav("home".into())), "Home", Bottom);
    let bar = row![left.spacing(8).width(Fill), home, search, right];
    let bar = bar.spacing(8).align_y(Center);
    bar.padding([0, 8]).height(64).into()
}

pub fn view(app: &App) -> El<'_> {
    if app.session.is_none() {
        return pages::login(app);
    }
    let scrim = |c: Color| {
        let s = mouse_area(theme::block(Fill, Fill, c, 0.0)).on_press(Message::MenuClose);
        let s = s.on_right_press(Message::MenuClose);
        s.interaction(Interaction::Idle)
    };
    let shield = |e| {
        mouse_area(e)
            .on_press(Message::Noop)
            .on_right_press(Message::Noop)
            .interaction(Interaction::Idle)
    };
    let modal = app.modal.as_ref().map(|(id, kind)| {
        let card = container(shield(modal(app, id, *kind))).center(Fill);
        let dim = if matches!(kind, 2 | 4) { 0.5 } else { 0.7 };
        stack![scrim(BG.scale_alpha(dim)), card]
    });
    let menu = app.menu.as_ref().map(|m| {
        let (ww, wh) = app.view_size();
        let (el, w, h) = pages::menu(app, m, 0);
        let x = [m.x, m.x + m.dx - w][usize::from(m.x + w + 8.0 > ww)];
        let y = [m.y, m.y - 2.0 * m.dy - h][usize::from(m.y + h + 8.0 > wh)];
        let (x, y) = (x.min(ww - w - 8.0).max(8.0), y.min(wh - h - 8.0).max(8.0));
        let child = (m.sub > 0).then(|| {
            let (el, sw, sh) = pages::menu(app, m, m.sub);
            let sx = [x + w - 4.0, x - sw + 4.0][usize::from(x + w + sw + 4.0 > ww)];
            let sy = y + ((m.sub_y - y - 4.0) / 40.0).floor() * 40.0;
            let sy = sy.min(wh - sh - 8.0).max(8.0);
            container(shield(el)).padding(padding::top(sy).left(sx.max(8.0)))
        });
        let at = padding::top(y).left(x);
        stack![scrim(theme::CLEAR), container(shield(el)).padding(at)].push(child)
    });
    let toast = app.toast.as_ref().map(|(_, t)| {
        let t = txt(t, 14.0).font(theme::fw(Medium)).color(BG);
        let t = container(t).padding([12, 16]).style(fill(TEXT, 8.0));
        let t = container(t).center_x(Fill).align_bottom(Fill);
        t.padding(padding::bottom(104))
    });
    let over = [modal, menu].into_iter().flatten().map(El::from);
    let over = over.chain(toast.map(El::from));
    if app.full {
        let s = app.current_song();
        let top = s.and_then(|s| app.covers.color(&s.cover));
        let w = app.view_size().0 - 428.0;
        let info = s.map(|s| {
            let lines = column![theme::ell(&*s.title, w, 64.0, Black)];
            let lines = lines
                .push(artists_line(&s.artists, 24.0, w, TEXT))
                .spacing(8);
            row![cover(app, &s.cover, 300.0, false), lines]
                .spacing(32)
                .align_y(iced::Bottom)
        });
        let from = s.map(|_| column![txt("Playing from", 12.0), bold(&app.source, 14.0)]);
        let body = column![from.map(|f| f.spacing(4)), Space::new().height(Fill)].push(info);
        let body = column![body.padding(48).height(Fill), player_bar(app)];
        let bg = [(0.0, top.unwrap_or(ELEVATED)), (1.0, BG)];
        let body = back(&bg, 0.0, body);
        return stack![body].extend(over).into();
    }
    let (page, sticky) = pages::route(app);
    let mut scroll = scroll(page).id(SCROLL).height(Fill);
    if !matches!(app.route.as_str(), "lyrics" | "settings") {
        let ((old_y, old_h), step) = (app.scroll(), app.row_h());
        let (t0, t1) = (pages::grid_y(app) - 120.0, pages::hero_h(app) - 24.0);
        let t2 = pages::banner_h(app) - 24.0;
        let t3 = pages::list_y(app) - pages::HEAD - 64.0;
        let key = move |y: f32| ((y / step) as usize, y > t0, y > t1, y > t2, y > t3);
        scroll = scroll.on_scroll(move |v| {
            let (y, b) = (v.absolute_offset().y, v.bounds().height);
            let c = v.content_bounds().height;
            app.at.set(y);
            match key(y) != key(old_y) || (b - old_h).abs() > 0.5 {
                true => Message::Scrolled(y, b, c),
                false => Message::Noop,
            }
        });
    }
    let main = stack![scroll].extend(sticky);
    let main = container(main).width(Fill).height(Fill).clip(true);
    let gap = || theme::block(8, Fill, BG, 0.0);
    let grip = |n| {
        let g = mouse_area(gap());
        let g = g.interaction(Interaction::ResizingHorizontally);
        g.on_press(Message::Drag(Some(n)))
    };
    let right: El = if app.panel > 0 {
        let p = [
            pages::now_playing,
            pages::queue_panel,
            pages::device_panel,
            pages::add_panel,
        ][app.panel as usize - 1](app);
        row![grip(1), container(p).width(app.right_w()).height(Fill)].into()
    } else {
        let show = icon_btn(i::LEFT, 16.0, Message::Panel(1));
        let show = tip(show, "Show Now Playing view", Left);
        row![gap(), container(show).center_x(40).center_y(Fill)].into()
    };
    let panels = row![gap(), lib_panel(app), grip(0), main].push(right);
    let black = |e| container(e).style(fill(BG, 0.0));
    let bottom = container(player_bar(app))
        .padding(padding::top(2))
        .center_y(88);
    let (top, bottom) = (black(top_bar(app)), black(bottom.into()));
    let panels = panels.push((app.panel > 0).then(gap));
    let base = column![top, panels.height(Fill), bottom];
    let caps = |w: f32| {
        let cap = |k: usize| image(CAPS[k].clone()).width(8).height(8);
        let r = |a, b| row![cap(a), Space::new().width(Fill), cap(b)];
        column![r(0, 1), Space::new().height(Fill), r(2, 3)].width(w)
    };
    let gap = || Space::new().width(8);
    let right = match app.panel > 0 {
        true => container(caps(app.right_w())),
        false => container(caps(48.0)).width(40).clip(true),
    };
    let caps = row![gap(), caps(app.lib_w()), gap(), caps(app.pane_w()), gap()].push(right);
    let pad = |h| Space::new().height(h);
    let caps = column![pad(64), caps.height(Fill), pad(88)];
    let tag = app.hover.as_deref().unwrap_or_default();
    let page = iced::widget::sensor(stack![base, caps].extend(over)).key_ref(tag);
    match tag.split_once(':') {
        Some(("tile" | "lib", route))
            if route.contains(':') && route != app.route && !app.hidden =>
        {
            page.delay(std::time::Duration::from_millis(150))
                .on_show(move |_| Message::Warm(route.into()))
                .into()
        }
        _ => page.into(),
    }
}
