use std::io::{Read, Write};
use std::net::TcpListener;

use ::image::{ImageFormat, Rgb, RgbImage};
use iced::advanced::renderer::Headless;
use iced::advanced::widget::{Id, Operation};
use iced::font::Weight::{Bold, Medium, Normal};
use iced::futures::StreamExt;
use iced::mouse::Event::CursorMoved;
use iced_test::runtime::user_interface::{Cache, UserInterface};
use iced_test::runtime::{Action, task::into_stream};
use iced_test::selector::Candidate;
use navify_audio::Event;
use serde_json::{Value, json};

use super::*;
use crate::api::{Server, parse};
use crate::pages::banner;
use crate::theme::width;

mod covers;
mod layout;
mod library;
mod lyrics;
mod network;
mod pixels;
mod playback;
mod playlists;
mod queue;
mod random;
mod search;
mod selection;
mod session;
mod settings;
mod unit;
mod ux;
mod window_state;

const MIX: &str = "playlist:p";

type Ui<'a> = iced_test::Simulator<'a, Message>;

fn with<T>(mut value: T, change: impl FnOnce(&mut T)) -> T {
    change(&mut value);
    value
}

fn song(id: &str) -> Song {
    Song {
        id: id.into(),
        title: id.into(),
        duration: 60.0,
        ..Default::default()
    }
}

fn item<T: crate::api::Data>(value: serde_json::Value) -> T {
    parse(value).expect("an item")
}

fn songs(ids: &str) -> Vec<Song> {
    ids.chars().map(|id| song(&id.to_string())).collect()
}

fn ids<'a>(songs: impl IntoIterator<Item = &'a Song>) -> String {
    songs.into_iter().map(|s| &*s.id).collect()
}

fn playlist(id: &str, changed: &str) -> Playlist {
    Playlist {
        id: id.into(),
        name: "Mix".into(),
        changed: changed.into(),
        ..Default::default()
    }
}

fn lib(playlists: Vec<Playlist>, songs: Vec<Song>) -> Lib {
    Lib {
        playlists,
        songs: Arc::new(songs),
        ..Default::default()
    }
}

fn albums(ids: std::ops::Range<usize>) -> Vec<Album> {
    item(ids.map(|id| json!({"id": id.to_string()})).collect())
}

fn catalog(albums: Vec<Album>, songs: Vec<Song>) -> Option<Catalog> {
    Some(Catalog::new("scan".into(), (vec![], albums, songs)))
}

fn index_of(marks: &str, songs: Vec<Song>) -> Option<Catalog> {
    Some(Catalog::new(marks.into(), (vec![], vec![], songs)))
}

fn play(songs: Vec<Song>) -> Message {
    Message::Play(songs, 0, String::new(), 0.0)
}

fn subsonic(reply: Value) -> (&'static str, String) {
    ("200 OK", json!({"subsonic-response": reply}).to_string())
}

static DISK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

static INPUT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn test_app() -> App {
    server_app("http://127.0.0.1:9".into(), false)
}

fn small_app(zoom: f32) -> App {
    let mut a = test_app();
    (a.cfg.settings.window, a.cfg.settings.zoom) = ((800.0, 600.0), zoom);
    a
}

fn app_at(route: &str) -> App {
    let mut a = test_app();
    let _ = a.update(Message::Nav(route.into()));
    a
}

fn mix_app(changed: &str, ids: &str) -> App {
    let mut a = test_app();
    put_mix(&mut a, changed);
    put(&mut a, MIX, (playlist("p", changed), songs(ids)));
    let _ = a.update(Message::Nav(MIX.into()));
    a
}

fn player_app() -> App {
    App {
        session: test_app().session,
        ..App::new(Config::default())
    }
}

fn server_app(url: String, native: bool) -> App {
    let server = Server {
        id: "x".into(),
        url,
        native,
        ..Default::default()
    };
    App {
        session: Some(Session::new(server)),
        ..Default::default()
    }
}

fn put(a: &mut App, key: &str, page: impl Any + Send + Sync) {
    a.pages.put(key.into(), Arc::new(page));
}

fn put_mix(a: &mut App, changed: &str) {
    put(a, "lib", lib(vec![playlist("p", changed)], vec![]));
}

fn server(a: &App) -> Server {
    a.session.as_ref().expect("a session").server.clone()
}

fn server_mut(a: &mut App) -> &mut Server {
    &mut a.session.as_mut().expect("a session").server
}

fn plays(a: &App) -> u64 {
    a.player.as_ref().map_or(0, |p| p.plays())
}

fn loaded(a: &mut App, key: &str, page: impl Any + Send + Sync) {
    loaded_at(a, key, 0, page);
}

fn loaded_at(a: &mut App, key: &str, offset: usize, page: impl Any + Send + Sync) {
    let (key, page) = (key.to_owned(), Mutex::new(Some(Arc::new(page) as AnyData)));
    drop(a.update(task(move |a| {
        a.page_loaded(key.clone(), offset, Ok(page.lock().expect("page").take()?))
    })));
}

fn send<const N: usize>(a: &mut App, messages: [Message; N]) -> &App {
    messages.into_iter().for_each(|m| drop(a.update(m)));
    a
}

fn star(kind: usize, ids: &[&str], on: bool) -> Message {
    let ids: Vec<crate::api::Id> = ids.iter().map(|&id| id.into()).collect();
    task(move |a| a.set_starred(kind, ids.clone(), on))
}

fn play_page(key: &str, mode: u8) -> Message {
    Message::PlayFrom(key.into(), mode, None)
}

fn play_at(key: &str, row: usize) -> Message {
    Message::PlayFrom(key.into(), 0, Some(row))
}

fn radio(id: &str) -> Message {
    Message::PlayFrom(format!("similar:{id}"), 4, None)
}

fn play_queue(i: usize) -> Message {
    task(move |a| a.play_queue(i))
}

fn remove_from_queue(i: usize) -> Message {
    task(move |a| a.remove_from_queue(i))
}

fn use_server(id: &str) -> Message {
    let id = id.to_owned();
    task(move |a| a.use_server(id.clone()))
}

fn edit_playlist(id: &str, name: &str, desc: &str, public: bool) -> Message {
    let args = (
        crate::api::Id::from(id),
        name.to_owned(),
        desc.to_owned(),
        public,
    );
    super::with(App::edit_info, args)
}

fn create_playlist(name: String, ids: Vec<crate::api::Id>) -> Message {
    task(move |a| a.create_playlist(name.clone(), ids.clone()))
}

fn open_modal(id: &str, kind: u8) -> Message {
    super::with(App::open_modal, (id.into(), kind))
}

fn row_menu(key: &str, row: usize) -> Message {
    super::with(App::open_row_menu, (key.into(), row))
}

fn arrow(up: bool, mods: Modifiers) -> Message {
    task(move |a| a.move_selection(up, mods))
}

fn key(combo: &str) -> Message {
    Message::Key(combo.into(), false)
}

fn playing(a: &App) -> &str {
    &a.current_song().expect("playing").id
}

fn queue(a: &App) -> String {
    ids(a.queue.iter())
}

fn rows(a: &App, key: &str) -> String {
    ids(a.songs_of(key).expect("a song list").0.iter())
}

fn cover(bytes: usize) -> Decoded {
    let image = image::Handle::from_rgba(1, 1, vec![0; 4]);
    (Some(Color::BLACK), image, bytes)
}

fn is_empty(task: Effect) -> bool {
    task.is_none_or(|task| into_stream(task).is_none())
}

async fn drain(a: &mut App, task: impl Into<Effect>, done: impl Fn(&App) -> bool) {
    let mut actions = into_stream(task.into().expect("a task")).expect("a stream");
    let run = async {
        while let Some(action) = actions.next().await {
            if let Action::Output(m) = action {
                let _ = a.handle(m);
                if done(a) {
                    break;
                }
            }
        }
    };
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, run).await.expect("a reply");
}

async fn drain_all(a: &mut App, task: impl Into<Effect>, done: impl Fn(&App) -> bool) {
    use iced::futures::stream::SelectAll;
    let mut actions = SelectAll::new();
    actions.extend(into_stream(task.into().expect("a task")));
    let run = async {
        while let Some(action) = actions.next().await {
            if let Action::Output(m) = action {
                actions.extend(a.handle(m).and_then(into_stream));
                if done(a) {
                    break;
                }
            }
        }
    };
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, run).await.expect("a reply");
}

async fn load(a: &mut App, key: &str) {
    let task = a.request(key, 0);
    drain(a, task, |a| a.pages.cache.contains_key(key)).await;
}

fn serve(reply: impl Fn(&str) -> (&'static str, String) + Send + Clone + 'static) -> String {
    serve_bytes(move |head| {
        let (status, body) = reply(head);
        (status, "application/json", body.into_bytes())
    })
}

fn serve_bytes(
    reply: impl Fn(&str) -> (&'static str, &'static str, Vec<u8>) + Send + Clone + 'static,
) -> String {
    let server = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", server.local_addr().expect("address"));
    std::thread::spawn(move || {
        for client in server.incoming() {
            let (mut client, reply) = (client.expect("client"), reply.clone());
            std::thread::spawn(move || {
                let mut head = [0; 4096];
                let n = client.read(&mut head).expect("request");
                let (status, kind, body) = reply(&String::from_utf8_lossy(&head[..n]));
                let n = body.len();
                let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {n}");
                write!(client, "{head}\r\nContent-Type: {kind}\r\n\r\n").expect("reply");
                client.write_all(&body).expect("reply");
            });
        }
    });
    url
}

fn index_app() -> App {
    let mut a = test_app();
    put_mix(&mut a, "v1");
    let entries = ["b", "a", "b"].map(Arc::from).into();
    let lists = Lists::from([("p".into(), ("v1".into(), entries))]);
    put(&mut a, "lists", lists);
    let titled = |(id, title): (&str, &str)| with(song(id), |v| v.title = title.into());
    let songs = [("a", "Z"), ("b", "A"), ("c", "A")].map(titled);
    a.catalog = catalog(vec![], songs.into());
    a
}

fn playlist_app(rules: serde_json::Value) -> App {
    let mut a = test_app();
    let p = playlist("p", "");
    let rules = Playlist { rules, ..p.clone() };
    put(&mut a, "lib", lib(vec![rules], vec![]));
    put(&mut a, MIX, (p, songs("abc")));
    let _ = a.nav(MIX.into());
    a
}

fn ui<'a>(size: impl Into<iced::Size>, view: impl Into<crate::theme::El<'a>>) -> Ui<'a> {
    let fonts = crate::theme::FONTS.map(Into::into).into();
    let default_font = crate::theme::figtree(Normal);
    let settings = iced::Settings {
        fonts,
        default_font,
        ..Default::default()
    };
    iced_test::Simulator::with_size(settings, size, view)
}

fn draw_view(a: &App) {
    drop(a.view(window::Id::unique()));
}

fn click_at(ui: &mut Ui<'_>, position: iced::Point) {
    ui.point_at(position);
    let moved = iced::Event::Mouse(CursorMoved { position });
    ui.simulate(std::iter::once(moved).chain(iced_test::simulator::click()));
}

async fn renderer() -> iced::Renderer {
    let renderer = iced::Renderer::new(Default::default(), 16.into(), Some("tiny-skia"));
    renderer.await.expect("a renderer")
}

fn window_ui(a: &App) -> Ui<'_> {
    ui(a.view_size(), a.view(window::Id::unique()))
}

fn text_with(ui: &mut Ui<'_>, start: &str) -> (String, iced::Rectangle) {
    texts(ui, |text| text.starts_with(start))
        .into_iter()
        .next()
        .expect(start)
}

fn texts(
    ui: &mut Ui<'_>,
    shown: impl Fn(&str) -> bool + Send + Sync,
) -> Vec<(String, iced::Rectangle)> {
    let mut texts = Vec::new();
    let _ = ui.find(|found: Candidate<'_>| {
        if let Candidate::Text {
            content, bounds, ..
        } = found
            && shown(content)
        {
            texts.push((content.to_string(), bounds));
        }
        None::<()>
    });
    texts
}

fn pane_right(a: &App) -> f32 {
    16.0 + a.library_width() + a.pane_w()
}

struct Offset(f32);

impl iced::advanced::widget::operation::Scrollable for Offset {
    fn snap_to(&mut self, _: iced::widget::operation::RelativeOffset<Option<f32>>) {}
    fn scroll_to(&mut self, offset: AbsoluteOffset<Option<f32>>) {
        self.0 = offset.y.unwrap_or(self.0);
    }
    fn scroll_by(&mut self, _: AbsoluteOffset, _: iced::Rectangle, _: iced::Rectangle) {}
}

fn queue_message(songs: Vec<Song>, next: bool) -> Message {
    task(move |a| a.add_to_queue(songs.clone(), next))
}
