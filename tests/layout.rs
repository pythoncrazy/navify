use iced::advanced::graphics::text::font_system;
use navify::api::{Album, Artist, Server, Session};
use navify::app::{App, Message};
use serde_json::{from_value, json};
use std::{sync::Arc, time::Instant};

#[test]
fn the_disc_menu_opens_at_its_label() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("navify-layout-test");
    for key in ["XDG_CONFIG_HOME", "XDG_CACHE_HOME"] {
        unsafe { std::env::set_var(key, &dir) };
    }
    let mut fonts = font_system().write().expect("font system");
    for font in [
        "Figtree-Regular",
        "Figtree-Medium",
        "lucide",
        "phosphor-fill",
    ] {
        let path = format!("{}/assets/fonts/{font}.ttf", env!("CARGO_MANIFEST_DIR"));
        fonts.load_font(std::fs::read(path).expect("a font").into());
    }
    drop(fonts);
    let mut a = App::new();
    let server = Server {
        url: "http://127.0.0.1:9".into(),
        ..Default::default()
    };
    a.session = Some(Session::new(server));
    let artist: Artist = from_value(json!({"id": "ar", "name": "N"})).expect("an artist");
    let albums: Vec<Album> = from_value(json!([{"id": "a", "name": "A"}])).expect("albums");
    let page = Arc::new((artist, albums));
    a.cache.insert("artist:ar".into(), (Instant::now(), page));
    for (group, label) in [
        ("all", "All"),
        ("single", "Singles and EPs"),
        ("compilation", "Compilations"),
    ] {
        let _ = a.update(Message::Nav(format!("discography:ar:{group}")));
        let view = a.view(iced::window::Id::unique());
        let mut ui = iced_test::Simulator::with_size(Default::default(), a.view_size(), view);
        let at = ui.find(label).expect("the group label").bounds();
        let x = navify::pages::disc_x(&a) + 8.0;
        assert!(
            (at.x - x).abs() < 0.01,
            "{label}: label at {}, menu at {x}",
            at.x
        );
    }
}
