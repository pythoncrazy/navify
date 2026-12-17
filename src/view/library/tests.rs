use super::*;

#[test]
fn sidebar_caches_sorted_filtered_rows() {
    let mut app = App::default();
    let put = |app: &mut App, lib: Lib| {
        let page = (std::time::Instant::now(), std::sync::Arc::new(lib) as _);
        app.cache.insert("lib".into(), page);
    };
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
    let first = |app: &App, find: &str| lib_rows(app, find, 0).unwrap().0[0].name.to_string();
    assert_eq!(first(&app, ""), "z");
    app.cfg.settings.lib_sort = 1;
    assert_eq!(first(&app, ""), "a");
    app.cfg.settings.pins.push("album:z".into());
    assert_eq!(first(&app, ""), "z");
    assert_eq!(first(&app, "a"), "a");
    app.lib_filter = 3;
    assert!(lib_rows(&app, "", 0).unwrap().0.is_empty());
    app.lib_filter = 0;
    put(&mut app, Lib::default());
    assert!(lib_rows(&app, "", 0).unwrap().0.is_empty());
}
