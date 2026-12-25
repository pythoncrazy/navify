use std::time::Duration;

use anyhow::anyhow;
use dbus::arg::{PropMap, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::channel::{MatchingReceiver, Sender as _};
use dbus::message::{MatchRule, Message as Packet};
use dbus_crossroads::{Crossroads, IfaceBuilder};
use tokio::sync::mpsc::UnboundedSender;

use super::{MENU, Tray, icon};
use crate::app::{Message, task};

const BUS: &str = "org.freedesktop.DBus";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ROOT: &str = "/StatusNotifierWatcher";
const NO_OWNER: &str = "org.freedesktop.DBus.Error.ServiceUnknown";
const WAIT: Duration = Duration::from_secs(2);

type Value = Variant<Box<dyn RefArg>>;
type MenuEvent = (i32, String, Value, u32);
type Ids = Vec<i32>;
type Sender = UnboundedSender<Message>;

pub fn spawn(tx: Sender) -> Tray {
    let run = move || {
        let result = Connection::new_session()
            .map_err(anyhow::Error::from)
            .and_then(|conn| {
                let has_host = setup(&conn, &tx)?;
                drop(tx.send(task(move |app| app.tray_host_changed(has_host))));
                let forever = Duration::from_millis(i32::MAX as u64);
                while conn.process(forever).is_ok() {}
                Ok(())
            });
        if let Err(e) = result {
            eprintln!("The tray icon is not available. {e}");
            drop(tx.send(task(|app| app.tray_host_changed(false))));
        }
    };
    std::thread::Builder::new().name("tray".into()).spawn(run)?;
    Ok((Box::new(()), false))
}

fn setup(conn: &Connection, tx: &Sender) -> anyhow::Result<bool> {
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    conn.request_name(&name, false, true, false)?;
    let mut crossroads = Crossroads::new();
    let icon = crossroads.register("org.kde.StatusNotifierItem", add_icon);
    crossroads.insert("/StatusNotifierItem", &[icon], tx.clone());
    let menu = crossroads.register("com.canonical.dbusmenu", add_menu);
    crossroads.insert("/Menu", &[menu], tx.clone());
    let hosts = [
        "StatusNotifierHostRegistered",
        "StatusNotifierHostUnregistered",
    ];
    let hosts = hosts.map(|member| MatchRule::new_signal(WATCHER, member));
    let owner = format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{WATCHER}'");
    for rule in hosts.iter().map(MatchRule::match_str).chain([owner]) {
        conn.add_match_no_cb(&rule)?;
    }
    let bus = conn.with_proxy(BUS, "/org/freedesktop/DBus", WAIT);
    let (has_watcher,): (bool,) = bus.method_call(BUS, "NameHasOwner", (WATCHER,))?;
    if has_watcher {
        announce(conn, &name).map_err(|()| anyhow!("Cannot register the tray icon."))?;
    }
    let host = tx.clone();
    let host_changed = move |signal: Packet, conn: &Connection| {
        let owner = signal.read3::<&str, &str, &str>().ok();
        let watcher_started = owner.map(|(_, _, new)| !new.is_empty());
        if watcher_started == Some(true) {
            let _ = announce(conn, &name);
        }
        let has_host = watcher_started != Some(false) && hosted(conn);
        host.send(task(move |app| app.tray_host_changed(has_host)))
            .is_ok()
    };
    let owner_changed = MatchRule::new_signal(BUS, "NameOwnerChanged");
    for rule in hosts.into_iter().chain([owner_changed]) {
        conn.start_receive(rule, Box::new(host_changed.clone()));
    }
    conn.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |call, conn| crossroads.handle_message(call, conn).is_ok()),
    );
    Ok(has_watcher && hosted(conn))
}

#[cfg(test)]
fn serve(conn: Connection, tx: Sender) -> Tray {
    let has_host = setup(&conn, &tx)?;
    let forever = Duration::from_millis(i32::MAX as u64);
    let run = move || {
        drop(tx.send(task(move |app| app.tray_host_changed(has_host))));
        while conn.process(forever).is_ok() {}
    };
    std::thread::Builder::new().name("tray".into()).spawn(run)?;
    Ok((Box::new(()), has_host))
}

fn announce(conn: &Connection, name: &str) -> Result<u32, ()> {
    let call = Packet::new_method_call(WATCHER, ROOT, WATCHER, "RegisterStatusNotifierItem");
    conn.send(call.expect("the D-Bus names are valid").append1(name))
}

fn hosted(conn: &Connection) -> bool {
    let watcher = conn.with_proxy(WATCHER, ROOT, WAIT);
    let hosted = watcher.get(WATCHER, "IsStatusNotifierHostRegistered");
    hosted.unwrap_or_else(|e: dbus::Error| e.name() != Some(NO_OWNER))
}

fn add_icon(b: &mut IfaceBuilder<Sender>) {
    let image = icon();
    let argb = image.pixels().flat_map(|p| [p[3], p[0], p[1], p[2]]);
    let (width, height) = (image.width() as i32, image.height() as i32);
    let pixmap = vec![(width, height, argb.collect::<Vec<u8>>())];
    for (name, value) in crate::theme::pairs! {
        "Category" => "ApplicationStatus", "Id" => "navify", "Title" => "Navify",
        "Status" => "Active", "IconName" => ""
    } {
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
