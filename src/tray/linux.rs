use std::time::Duration;

use dbus::arg::{PropMap, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::channel::{MatchingReceiver, Sender};
use dbus::message::{MatchRule, Message as Packet};
use dbus_crossroads::Crossroads;
use tokio::sync::mpsc::UnboundedSender;

use super::{MENU, Tray, icon};
use crate::app::{Message, act};

const BUS: &str = "org.freedesktop.DBus";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

type Value = Variant<Box<dyn RefArg>>;
type MenuEvent = (i32, String, Value, u32);
type Ids = Vec<i32>;

pub fn spawn(tx: UnboundedSender<Message>) -> Tray {
    let text = |e: dbus::Error| e.to_string();
    let conn = Connection::new_session().map_err(text)?;
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    conn.request_name(&name, false, true, false).map_err(text)?;
    let mut crossroads = Crossroads::new();
    register_icon(&mut crossroads, tx.clone());
    register_menu(&mut crossroads, tx.clone());
    let announce = move |conn: &Connection| {
        let path = "/StatusNotifierWatcher";
        let call = Packet::new_method_call(WATCHER, path, WATCHER, "RegisterStatusNotifierItem");
        conn.send(call.expect("the D-Bus names are valid").append1(&name))
    };
    let rule = format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{WATCHER}'");
    conn.add_match_no_cb(&rule).map_err(text)?;
    let bus = conn.with_proxy(BUS, "/org/freedesktop/DBus", Duration::from_secs(2));
    let owned = bus.method_call(BUS, "NameHasOwner", (WATCHER,));
    let (has_host,): (bool,) = owned.map_err(text)?;
    if has_host {
        announce(&conn).map_err(|()| "Cannot register the tray icon.".to_string())?;
    }
    let host_changed = move |signal: Packet, conn: &Connection| {
        let owners = signal.read3::<&str, &str, &str>();
        let has_host = owners.is_ok_and(|(_, _, new)| !new.is_empty());
        if has_host {
            let _ = announce(conn);
        }
        tx.send(act(move |app| app.tray_host = has_host)).is_ok()
    };
    let owner_rule = MatchRule::new_signal(BUS, "NameOwnerChanged");
    conn.start_receive(owner_rule, Box::new(host_changed));
    conn.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |call, conn| crossroads.handle_message(call, conn).is_ok()),
    );
    let forever = Duration::from_millis(i32::MAX as u64);
    std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || while conn.process(forever).is_ok() {})
        .map_err(|e| e.to_string())?;
    Ok((Box::new(()), has_host))
}

fn register_icon(crossroads: &mut Crossroads, tx: UnboundedSender<Message>) {
    let image = icon();
    let argb = image.pixels().flat_map(|p| [p[3], p[0], p[1], p[2]]);
    let (width, height) = (image.width() as i32, image.height() as i32);
    let pixmap = vec![(width, height, argb.collect::<Vec<u8>>())];
    let token = crossroads.register("org.kde.StatusNotifierItem", move |b| {
        for (name, value) in [
            ("Category", "ApplicationStatus"),
            ("Id", "navify"),
            ("Title", "Navify"),
            ("Status", "Active"),
            ("IconName", ""),
        ] {
            b.property(name).get(move |_, _| Ok(value.to_string()));
        }
        b.property("IconPixmap").get(move |_, _| Ok(pixmap.clone()));
        b.property("ItemIsMenu").get(|_, _| Ok(false));
        b.property("Menu").get(|_, _| Ok(dbus::Path::from("/Menu")));
        for (name, item) in [("Activate", 0), ("SecondaryActivate", 1)] {
            let tx = tx.clone();
            b.method(name, ("x", "y"), (), move |_, _, _: (i32, i32)| {
                drop(tx.send(MENU[item].1.clone()));
                Ok(())
            });
        }
    });
    crossroads.insert("/StatusNotifierItem", &[token], ());
}

fn register_menu(crossroads: &mut Crossroads, tx: UnboundedSender<Message>) {
    let properties = |id: usize| {
        let (key, value) = match id {
            0 => ("children-display", "submenu"),
            _ => ("label", MENU[id - 1].0),
        };
        let value: Value = Variant(Box::new(value.to_string()));
        PropMap::from([(key.to_string(), value)])
    };
    let layout = move |_: &mut _, _: &mut _, _: (i32, i32, Vec<String>)| {
        let entry =
            |id| -> Value { Variant(Box::new((id as i32, properties(id), Vec::<Value>::new()))) };
        let entries: Vec<Value> = (1..=MENU.len()).map(entry).collect();
        Ok((1u32, (0, properties(0), entries)))
    };
    let group = move |_: &mut _, _: &mut _, (ids, _): (Ids, Vec<String>)| {
        let known = ids
            .into_iter()
            .filter(|&id| (0..=MENU.len() as i32).contains(&id));
        let items: Vec<_> = known.map(|id| (id, properties(id as usize))).collect();
        Ok((items,))
    };
    let click = move |(id, event, _, _): &MenuEvent| {
        if event == "clicked" && (1..=MENU.len() as i32).contains(id) {
            drop(tx.send(MENU[*id as usize - 1].1.clone()));
        }
    };
    let click_one = click.clone();
    let token = crossroads.register("com.canonical.dbusmenu", move |b| {
        b.property("Version").get(|_, _| Ok(3u32));
        for (name, value) in [("Status", "normal"), ("TextDirection", "ltr")] {
            b.property(name).get(move |_, _| Ok(value.to_string()));
        }
        let args = ("parentId", "recursionDepth", "propertyNames");
        b.method("GetLayout", args, ("revision", "layout"), layout);
        let args = ("ids", "propertyNames");
        b.method("GetGroupProperties", args, ("properties",), group);
        let args = ("id", "eventId", "data", "timestamp");
        b.method("Event", args, (), move |_, _, event: MenuEvent| {
            click_one(&event);
            Ok(())
        });
        let events = move |_: &mut _, _: &mut _, (events,): (Vec<MenuEvent>,)| {
            events.iter().for_each(&click);
            Ok((Ids::new(),))
        };
        b.method("EventGroup", ("events",), ("idErrors",), events);
        let about = |_: &mut _, _: &mut _, _: (i32,)| Ok((false,));
        b.method("AboutToShow", ("id",), ("needUpdate",), about);
        let about_group = |_: &mut _, _: &mut _, _: (Ids,)| Ok((Ids::new(), Ids::new()));
        let outputs = ("updatesNeeded", "idErrors");
        b.method("AboutToShowGroup", ("ids",), outputs, about_group);
    });
    crossroads.insert("/Menu", &[token], ());
}
