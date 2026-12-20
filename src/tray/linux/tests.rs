use super::*;

#[test]
fn an_empty_id_list_gives_the_properties_of_all_menu_items() {
    struct Replies(std::cell::RefCell<Vec<Packet>>);
    impl dbus::channel::Sender for Replies {
        fn send(&self, reply: Packet) -> Result<u32, ()> {
            self.0.borrow_mut().push(reply);
            Ok(0)
        }
    }
    let (path, iface) = ("/Menu", "com.canonical.dbusmenu");
    let mut crossroads = Crossroads::new();
    let menu = crossroads.register(iface, add_menu);
    crossroads.insert(path, &[menu], tokio::sync::mpsc::unbounded_channel().0);
    let call = Packet::new_method_call("a.b", path, iface, "GetGroupProperties");
    let mut call = call
        .expect("a call")
        .append2(Ids::new(), Vec::<String>::new());
    call.set_serial(1);
    let replies = Replies(Default::default());
    assert!(crossroads.handle_message(call, &replies).is_ok());
    let items: Vec<(i32, PropMap)> = replies.0.borrow()[0].read1().expect("the properties");
    let ids: Vec<i32> = items.iter().map(|item| item.0).collect();
    assert_eq!(ids, (0..=MENU.len() as i32).collect::<Vec<_>>());
}

#[tokio::test]
async fn the_app_knows_when_the_watcher_has_a_host() {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    let bus = crate::power::tests::bus();
    let watcher = Connection::from(crate::power::tests::channel(&bus.1));
    watcher
        .request_name(WATCHER, false, false, false)
        .expect("the watcher name");
    let host = std::sync::Arc::new(AtomicBool::new(false));
    let mut crossroads = Crossroads::new();
    let iface = crossroads.register(WATCHER, |b: &mut IfaceBuilder<()>| {
        let hosted = host.clone();
        b.property("IsStatusNotifierHostRegistered")
            .get(move |_, _| Ok(hosted.load(Relaxed)));
        b.method(
            "RegisterStatusNotifierItem",
            ("service",),
            (),
            |_, _, _: (String,)| Ok(()),
        );
    });
    crossroads.insert(ROOT, &[iface], ());
    std::thread::spawn(move || crossroads.serve(&watcher));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let conn = Connection::from(crate::power::tests::channel(&bus.1));
    let (_tray, has_host) = serve(conn, tx).expect("the tray icon");
    let mut app = crate::app::App::default();
    app.tray_host = has_host;
    let client = crate::power::tests::channel(&bus.1);
    for (on, member) in [
        (false, ""),
        (true, "StatusNotifierHostRegistered"),
        (false, "StatusNotifierHostUnregistered"),
    ] {
        host.store(on, Relaxed);
        if !member.is_empty() {
            let signal = Packet::new_signal(ROOT, WATCHER, member).expect("a signal");
            client.send(signal).expect("the signal goes out");
        }
        let change = async {
            while app.tray_host != on {
                let Some(Message::Do(change)) = rx.recv().await else {
                    panic!("the tray thread stopped");
                };
                drop(change(&mut app));
            }
        };
        let wait = tokio::time::timeout(Duration::from_secs(5), change).await;
        wait.unwrap_or_else(|_| panic!("the app does not know that the host is {on}"));
    }
}
