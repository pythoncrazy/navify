use std::time::Duration;

use anyhow::anyhow;
use dbus::arg::{PropMap, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::channel::{MatchingReceiver, Sender as _};
use dbus::message::{MatchRule, Message as Packet};
use dbus_crossroads::{Crossroads, IfaceBuilder};
use tokio::sync::mpsc::UnboundedSender;

use super::{MENU, Tray, icon};
use crate::app::{Message, task};

const BUS: &str = "org.freedesktop.DBus";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

type Value = Variant<Box<dyn RefArg>>;
type MenuEvent = (i32, String, Value, u32);
type Ids = Vec<i32>;
type Sender = UnboundedSender<Message>;

pub fn spawn(tx: Sender) -> Tray {
    let conn = Connection::new_session()?;
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    conn.request_name(&name, false, true, false)?;
    let mut crossroads = Crossroads::new();
    let icon = crossroads.register("org.kde.StatusNotifierItem", add_icon);
    crossroads.insert("/StatusNotifierItem", &[icon], tx.clone());
    let menu = crossroads.register("com.canonical.dbusmenu", add_menu);
    crossroads.insert("/Menu", &[menu], tx.clone());
    let announce = move |conn: &Connection| {
        let path = "/StatusNotifierWatcher";
        let call = Packet::new_method_call(WATCHER, path, WATCHER, "RegisterStatusNotifierItem");
        conn.send(call.expect("the D-Bus names are valid").append1(&name))
    };
    let rule = format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{WATCHER}'");
    conn.add_match_no_cb(&rule)?;
    let bus = conn.with_proxy(BUS, "/org/freedesktop/DBus", Duration::from_secs(2));
    let (has_host,): (bool,) = bus.method_call(BUS, "NameHasOwner", (WATCHER,))?;
    if has_host {
        announce(&conn).map_err(|()| anyhow!("Cannot register the tray icon."))?;
    }
    let host_changed = move |signal: Packet, conn: &Connection| {
        let owners = signal.read3::<&str, &str, &str>();
        let has_host = owners.is_ok_and(|(_, _, new)| !new.is_empty());
        if has_host {
            let _ = announce(conn);
        }
        tx.send(task(move |app| app.tray_host_changed(has_host)))
            .is_ok()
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
        .spawn(move || while conn.process(forever).is_ok() {})?;
    Ok((Box::new(()), has_host))
}

fn add_icon(b: &mut IfaceBuilder<Sender>) {
    let image = icon();
    let argb = image.pixels().flat_map(|p| [p[3], p[0], p[1], p[2]]);
    let (width, height) = (image.width() as i32, image.height() as i32);
    let pixmap = vec![(width, height, argb.collect::<Vec<u8>>())];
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
        b.method(name, ("x", "y"), (), move |_, tx, _: (i32, i32)| {
            drop(tx.send(MENU[item].1.clone()));
            Ok(())
        });
    }
}

fn add_menu(b: &mut IfaceBuilder<Sender>) {
    let entry = |id: i32| MENU.into_iter().nth((id as usize).wrapping_sub(1));
    let properties = move |id: i32| {
        let (key, value) = match id {
            0 => ("children-display", "submenu"),
            _ => ("label", entry(id)?.0),
        };
        let value: Value = Variant(Box::new(value.to_string()));
        Some((id, PropMap::from([(key.to_string(), value)])))
    };
    let click = move |tx: &Sender, (id, event, _, _): MenuEvent| {
        if let Some((_, message)) = entry(id).filter(|_| event == "clicked") {
            drop(tx.send(message));
        }
    };
    b.property("Version").get(|_, _| Ok(3u32));
    for (name, value) in [("Status", "normal"), ("TextDirection", "ltr")] {
        b.property(name).get(move |_, _| Ok(value.to_string()));
    }
    let args = ("parentId", "recursionDepth", "propertyNames");
    let layout = move |_: &mut _, _: &mut _, _: (i32, i32, Vec<String>)| {
        let entries = (1..).map_while(properties);
        let entries = entries
            .map(|(id, label)| -> Value { Variant(Box::new((id, label, Vec::<Value>::new()))) });
        let (root, kind) = properties(0).expect("the root has properties");
        Ok((1u32, (root, kind, entries.collect::<Vec<_>>())))
    };
    b.method("GetLayout", args, ("revision", "layout"), layout);
    let args = ("ids", "propertyNames");
    let group = move |_: &mut _, _: &mut _, (mut ids, _): (Ids, Vec<String>)| {
        if ids.is_empty() {
            ids = (0..=MENU.len() as i32).collect();
        }
        Ok((ids.into_iter().filter_map(properties).collect::<Vec<_>>(),))
    };
    b.method("GetGroupProperties", args, ("properties",), group);
    let args = ("id", "eventId", "data", "timestamp");
    b.method("Event", args, (), move |_, tx, event: MenuEvent| {
        click(tx, event);
        Ok(())
    });
    let events = move |_: &mut _, tx: &mut Sender, (events,): (Vec<MenuEvent>,)| {
        events.into_iter().for_each(|event| click(tx, event));
        Ok((Ids::new(),))
    };
    b.method("EventGroup", ("events",), ("idErrors",), events);
    let about = |_: &mut _, _: &mut _, _: (i32,)| Ok((false,));
    b.method("AboutToShow", ("id",), ("needUpdate",), about);
    let about_group = |_: &mut _, _: &mut _, _: (Ids,)| Ok((Ids::new(), Ids::new()));
    let outputs = ("updatesNeeded", "idErrors");
    b.method("AboutToShowGroup", ("ids",), outputs, about_group);
}

#[cfg(test)]
mod tests;
