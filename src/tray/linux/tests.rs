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

#[test]
fn get_layout_honors_parent_id_and_recursion_depth() {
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
    let mut ask = |parent: i32, depth: i32| {
        let mut call = Packet::new_method_call("a.b", path, iface, "GetLayout")
            .expect("a call")
            .append3(parent, depth, Vec::<String>::new());
        call.set_serial(1);
        let replies = Replies(Default::default());
        assert!(crossroads.handle_message(call, &replies).is_ok());
        replies.0.into_inner().pop().expect("a reply")
    };
    let (_, (id, _, children)): (u32, (i32, PropMap, Vec<Value>)) =
        ask(0, -1).read2().expect("root layout");
    assert_eq!((id, children.len()), (0, MENU.len()));
    let (_, (id, _, children)): (u32, (i32, PropMap, Vec<Value>)) =
        ask(0, 0).read2().expect("shallow root layout");
    assert_eq!((id, children.len()), (0, 0));
    let (_, (id, props, children)): (u32, (i32, PropMap, Vec<Value>)) =
        ask(1, -1).read2().expect("item layout");
    assert_eq!((id, children.len()), (1, 0));
    assert_eq!(
        props.get("label").and_then(|v| v.0.as_str()),
        Some(MENU[0].0)
    );
    assert_eq!(ask(99, -1).msg_type(), dbus::MessageType::Error);
}

#[test]
fn hosted_returns_false_on_dbus_errors_other_than_unknown_property() {
    let bus = crate::power::tests::bus();
    let client = Connection::from(crate::power::tests::channel(&bus.1));
    assert!(!hosted(&client));
    let watcher = Connection::from(crate::power::tests::channel(&bus.1));
    watcher
        .request_name(WATCHER, false, false, false)
        .expect("the watcher name");
    let mut cr = Crossroads::new();
    let iface = cr.register(WATCHER, |b: &mut IfaceBuilder<()>| {
        b.property("ProtocolVersion").get(|_, _| Ok(0i32));
    });
    cr.insert(ROOT, &[iface], ());
    let handle = std::thread::spawn(move || cr.serve(&watcher));
    assert!(hosted(&client));
    drop(bus);
    let _ = handle.join();
    assert!(!hosted(&client));
}

#[tokio::test]
async fn setup_does_not_deadlock_a_watcher_and_bus_drop_clears_host() {
    let bus = crate::power::tests::bus();
    let addr = bus.1.clone();
    let watcher = Connection::from(crate::power::tests::channel(&addr));
    watcher
        .request_name(WATCHER, false, false, false)
        .expect("the watcher name");
    let (inspected_tx, inspected_rx) = std::sync::mpsc::channel();
    let mut cr = Crossroads::new();
    let iface = cr.register(WATCHER, |b: &mut IfaceBuilder<()>| {
        b.property("IsStatusNotifierHostRegistered")
            .get(|_, _| Ok(true));
        b.method(
            "RegisterStatusNotifierItem",
            ("service",),
            (),
            move |_, _, (service,): (String,)| {
                let probe = Connection::from(crate::power::tests::channel(&addr));
                let item =
                    probe.with_proxy(&service, "/StatusNotifierItem", Duration::from_secs(1));
                let id: String = item
                    .get("org.kde.StatusNotifierItem", "Id")
                    .expect("icon id");
                let _ = inspected_tx.send(id);
                Ok(())
            },
        );
    });
    cr.insert(ROOT, &[iface], ());
    std::thread::spawn(move || cr.serve(&watcher));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let conn = Connection::from(crate::power::tests::channel(&bus.1));
    let start = std::time::Instant::now();
    let (_tray, has_host) = serve(conn, tx).expect("the tray icon");
    assert!(has_host);
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(
        inspected_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("watcher read icon"),
        "navify"
    );
    let mut app = crate::app::App::default();
    app.tray_host = has_host;
    drop(bus);
    let cleared = tokio::time::timeout(Duration::from_secs(5), async {
        while app.tray_host {
            let Some(Message::Do(change)) = rx.recv().await else {
                panic!("the tray channel closed");
            };
            drop(change(&mut app));
        }
    })
    .await;
    assert!(cleared.is_ok(), "dropping the bus did not clear tray_host");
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
