use std::any::Any;

#[cfg(not(target_os = "linux"))]
use tokio::sync::mpsc::UnboundedSender;

use crate::app::Message;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::spawn;

pub type Tray = Result<(Box<dyn Any>, bool), String>;

const MENU: [(&str, Message); 5] = [
    ("Show Navify", Message::ShowWindow),
    ("Play or pause", Message::Toggle),
    ("Next track", Message::Next(true)),
    ("Previous track", Message::Prev),
    ("Quit", Message::Close),
];

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn icon() -> image::RgbaImage {
    let png = include_bytes!("../assets/icons/hicolor/32x32/apps/navify.png");
    let image = image::load_from_memory(png).expect("the tray icon is a PNG");
    image.into_rgba8()
}

#[cfg(any(windows, target_os = "macos"))]
pub fn spawn(tx: UnboundedSender<Message>) -> Tray {
    use tray_icon::menu::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState::Up, TrayIconBuilder, TrayIconEvent};
    let (menu, separator) = (Menu::new(), PredefinedMenuItem::separator());
    let entries = MENU.map(|(label, _)| MenuItem::new(label, true, None));
    let [show, toggle, next, previous, quit] = &entries;
    let items: [&dyn IsMenuItem; 6] = [show, toggle, next, previous, &separator, quit];
    menu.append_items(&items).map_err(|e| e.to_string())?;
    let (ids, menu_tx) = (entries.map(|entry| entry.id().clone()), tx.clone());
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if let Some(i) = ids.iter().position(|id| *id == event.id) {
            drop(menu_tx.send(MENU[i].1.clone()));
        }
    }));
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: Up,
            ..
        } = event
        {
            drop(tx.send(Message::ShowWindow));
        }
    }));
    let image = icon();
    let (width, height) = image.dimensions();
    let icon = Icon::from_rgba(image.into_raw(), width, height).map_err(|e| e.to_string())?;
    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Navify")
        .with_icon(icon)
        .with_menu_on_left_click(cfg!(target_os = "macos"))
        .build()
        .map(|tray| (Box::new(tray) as Box<dyn Any>, true))
        .map_err(|e| e.to_string())
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn spawn(_: UnboundedSender<Message>) -> Tray {
    Err("This system has no tray support.".into())
}
