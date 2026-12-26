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
use crate::power::{serve_crossroads, str_props, val};

const BUS: &str = "org.freedesktop.DBus";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ROOT: &str = "/StatusNotifierWatcher";
const UNKNOWN_PROP: &str = "org.freedesktop.DBus.Error.UnknownProperty";
const WAIT: Duration = Duration::from_secs(2);

type Value = Variant<Box<dyn RefArg>>;
type MenuEvent = (i32, String, Value, u32);
type Ids = Vec<i32>;
type Sender = UnboundedSender<Message>;

fn serve_loop(conn: Connection, tx: Sender, has_host: bool) {
    drop(tx.send(task(move |app| app.tray_host_changed(has_host))));
    if let Err(e) = crate::power::watch_theme(&conn, tx.clone()) {
        eprintln!("Could not monitor the desktop colors. {e}");
    }
    while conn.process(Duration::from_millis(i32::MAX as u64)).is_ok() {}
    drop(tx.send(task(|app| app.tray_host_changed(false))));
}

pub fn spawn(tx: Sender) -> Tray {
    let run = move || match Connection::new_session() {
        Ok(conn) => {
            let has_host = setup(&conn, &tx).unwrap_or_else(|e| {
                eprintln!("The tray icon is not available. {e}");
                false
            });
            serve_loop(conn, tx, has_host);
        }
        Err(e) => {
            eprintln!("Could not connect to the session bus. {e}");
            drop(tx.send(task(|app| app.tray_host_changed(false))));
        }
    };
    std::thread::Builder::new().name("tray".into()).spawn(run)?;
    Ok((Box::new(()), false))
}

fn setup(conn: &Connection, tx: &Sender) -> anyhow::Result<bool> {
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    conn.request_name(&name, false, true, false)?;
    let mut cr = Crossroads::new();
    let icon = cr.register("org.kde.StatusNotifierItem", add_icon);
    let menu = cr.register("com.canonical.dbusmenu", add_menu);
    cr.insert("/StatusNotifierItem", &[icon], tx.clone());
    cr.insert("/Menu", &[menu], tx.clone());
    let hosts = [
        "StatusNotifierHostRegistered",
        "StatusNotifierHostUnregistered",
    ];
    let hosts = hosts.map(|m| MatchRule::new_signal(WATCHER, m));
    let owner = format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{WATCHER}'");
    for rule in hosts.iter().map(MatchRule::match_str).chain([owner]) {
        conn.add_match_no_cb(&rule)?;
    }
    serve_crossroads(conn, cr);
    let bus = conn.with_proxy(BUS, "/org/freedesktop/DBus", WAIT);
    let (has_watcher,): (bool,) = bus.method_call(BUS, "NameHasOwner", (WATCHER,))?;
    let has_host = has_watcher && hosted(conn);
    if has_watcher {
        announce(conn, &name).map_err(|()| anyhow!("Cannot register the tray icon."))?;
    }
    let host = tx.clone();
    let host_changed = move |signal: Packet, conn: &Connection| {
        let owner = signal.read3::<&str, &str, &str>().ok();
        let started = owner.map(|(_, _, n)| !n.is_empty());
        let has_host = started != Some(false) && hosted(conn);
        if started == Some(true) {
            let _ = announce(conn, &name);
        }
        host.send(task(move |app| app.tray_host_changed(has_host)))
            .is_ok()
    };
    let owner_changed = MatchRule::new_signal(BUS, "NameOwnerChanged");
    for rule in hosts.into_iter().chain([owner_changed]) {
        conn.start_receive(rule, Box::new(host_changed.clone()));
    }
    Ok(has_host)
}

#[cfg(test)]
fn serve(conn: Connection, tx: Sender) -> Tray {
    let has_host = setup(&conn, &tx)?;
    let run = move || serve_loop(conn, tx, has_host);
    std::thread::Builder::new().name("tray".into()).spawn(run)?;
    Ok((Box::new(()), has_host))
}

fn announce(conn: &Connection, name: &str) -> Result<u32, ()> {
    let call = Packet::new_method_call(WATCHER, ROOT, WATCHER, "RegisterStatusNotifierItem");
    conn.send(call.expect("the D-Bus names are valid").append1(name))
}

fn hosted(conn: &Connection) -> bool {
    let watcher = conn.with_proxy(WATCHER, ROOT, WAIT);
    match watcher.get(WATCHER, "IsStatusNotifierHostRegistered") {
        Ok(on) => on,
        Err(e) => e.name() == Some(UNKNOWN_PROP),
    }
}

fn add_icon(b: &mut IfaceBuilder<Sender>) {
    let image = icon();
    let argb = image.pixels().flat_map(|p| [p[3], p[0], p[1], p[2]]);
    let (w, h) = (image.width() as i32, image.height() as i32);
    let pixmap = vec![(w, h, argb.collect::<Vec<u8>>())];
    let props = crate::theme::pairs! {
        "Category" => "ApplicationStatus", "Id" => "navify", "Title" => "Navify",
        "Status" => "Active", "IconName" => ""
    };
    str_props(b, &props);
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
    let props = move |id: i32| {
        let (k, v) = match id {
            0 => ("children-display", "submenu"),
            _ => ("label", entry(id)?.0),
        };
        Some((id, PropMap::from([(k.into(), val(v.to_owned()))])))
    };
    let click = move |tx: &Sender, (id, ev, _, _): MenuEvent| {
        if let Some((_, msg)) = entry(id).filter(|_| ev == "clicked") {
            drop(tx.send(msg));
        }
        Ok(())
    };
    b.property("Version").get(|_, _| Ok(3u32));
    str_props(b, &[("Status", "normal"), ("TextDirection", "ltr")]);
    let layout = move |_: &mut _, _: &mut _, (parent, depth, _): (i32, i32, Vec<String>)| {
        let (id, kind) =
            props(parent).ok_or_else(|| dbus_crossroads::MethodErr::invalid_arg(&parent))?;
        let items = (id == 0 && depth != 0)
            .then(|| {
                (1..)
                    .map_while(props)
                    .map(|(id, p)| val((id, p, Vec::<Value>::new())))
            })
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        Ok((1u32, (id, kind, items)))
    };
    let args = ("parentId", "recursionDepth", "propertyNames");
    b.method("GetLayout", args, ("revision", "layout"), layout);
    let group = move |_: &mut _, _: &mut _, (mut ids, _): (Ids, Vec<String>)| {
        if ids.is_empty() {
            ids = (0..=MENU.len() as i32).collect();
        }
        Ok((ids.into_iter().filter_map(props).collect::<Vec<_>>(),))
    };
    let args = ("ids", "propertyNames");
    b.method("GetGroupProperties", args, ("properties",), group);
    let args = ("id", "eventId", "data", "timestamp");
    b.method("Event", args, (), move |_, tx, ev| click(tx, ev));
    let many = move |_: &mut _, tx: &mut Sender, (evs,): (Vec<MenuEvent>,)| {
        evs.into_iter().try_for_each(|ev| click(tx, ev))?;
        Ok((Ids::new(),))
    };
    b.method("EventGroup", ("events",), ("idErrors",), many);
    let about = |_: &mut _, _: &mut _, _: (i32,)| Ok((false,));
    b.method("AboutToShow", ("id",), ("needUpdate",), about);
    let about_g = |_: &mut _, _: &mut _, _: (Ids,)| Ok((Ids::new(), Ids::new()));
    let out = ("updatesNeeded", "idErrors");
    b.method("AboutToShowGroup", ("ids",), out, about_g);
}

#[cfg(test)]
mod tests;
