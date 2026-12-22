use super::*;
use crate::api::Album;

#[test]
fn sidebar_caches_sorted_filtered_rows() {
    let mut app = App::default();
    let put = |app: &mut App, lib: Lib| app.pages.put("lib".into(), std::sync::Arc::new(lib));
    let albums = ["z", "a"].map(|name| Album {
        id: name.into(),
        name: name.into(),
        ..Default::default()
    });
    let lib = Lib {
        albums: albums.into(),
        ..Default::default()
    };
    put(&mut app, lib);
    let first = |app: &App, find: &str| {
        let (lib, order) = lib_order(app, find).unwrap();
        lib_row(lib, order[0] as usize).1.to_string()
    };
    assert_eq!(first(&app, ""), "z");
    app.cfg.settings.lib_sort = 1;
    assert_eq!(first(&app, ""), "a");
    app.cfg.settings.pins.push("album:z".into());
    assert_eq!(first(&app, ""), "z");
    assert_eq!(first(&app, "a"), "a");
    app.lib_filter = 3;
    assert!(lib_order(&app, "").unwrap().1.is_empty());
    app.lib_filter = 0;
    put(&mut app, Lib::default());
    assert!(lib_order(&app, "").unwrap().1.is_empty());
}

#[test]
fn the_alphabetical_sort_ignores_accents_and_articles_as_the_index() {
    let mut app = App::default();
    let albums = ["The Cat", "\u{c9}clair", "apple", "Fig", "Dog"].map(|name| Album {
        id: name.into(),
        name: name.into(),
        ..Default::default()
    });
    let lib = Lib {
        albums: albums.into(),
        ..Default::default()
    };
    app.pages.put("lib".into(), std::sync::Arc::new(lib));
    app.cfg.settings.lib_sort = 1;
    let (lib, order) = lib_order(&app, "").unwrap();
    let names: Vec<_> = order.iter().map(|&i| lib_row(lib, i as usize).1).collect();
    assert_eq!(names, ["apple", "The Cat", "Dog", "\u{c9}clair", "Fig"]);
    let mut lib = lib.clone();
    for (album, artist) in lib.albums.iter_mut().zip(["Zoe", "The Bug", "\u{c0}ra"]) {
        album.artist = artist.into();
    }
    lib.albums.truncate(3);
    app.pages.put("lib".into(), std::sync::Arc::new(lib));
    app.cfg.settings.lib_sort = 2;
    let (lib, order) = lib_order(&app, "").unwrap();
    let names: Vec<_> = order.iter().map(|&i| lib_row(lib, i as usize).4).collect();
    assert_eq!(names, ["\u{c0}ra", "The Bug", "Zoe"]);
}
