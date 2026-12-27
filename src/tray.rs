use std::any::Any;

#[cfg(not(target_os = "linux"))]
use tokio::sync::mpsc::UnboundedSender;

use crate::app::{App, Message, task};

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::spawn;

pub type Tray = anyhow::Result<(Box<dyn Any>, bool)>;

fn menu() -> [(&'static str, Message); 5] {
    crate::theme::pairs! {
        "Show Navify" => task(App::show_window), "Play or pause" => Message::Toggle,
        "Next track" => Message::Next(true), "Previous track" => Message::Prev,
        "Quit" => task(App::quit)
    }
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn icon() -> image::RgbaImage {
    let png = include_bytes!("../assets/icons/hicolor/32x32/apps/navify.png");
    let img = image::load_from_memory(png).expect("the tray icon is a PNG");
    img.into_rgba8()
}

#[cfg(any(windows, target_os = "macos"))]
pub fn spawn(tx: UnboundedSender<Message>) -> Tray {
    use std::sync::Arc;
    use tray_icon::menu::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState::Up, TrayIconBuilder, TrayIconEvent};
    let (m, sep, defs) = (Menu::new(), PredefinedMenuItem::separator(), menu());
    let entries = defs.each_ref().map(|(l, _)| MenuItem::new(l, true, None));
    let [a, b, c, d, e] = &entries;
    m.append_items(&[a as &dyn IsMenuItem, b, c, d, &sep, e])?;
    let (ids, mtx) = (entries.map(|e| e.id().clone()), tx.clone());
    MenuEvent::set_event_handler(Some(Arc::new(move |ev: MenuEvent| {
        if let Some(i) = ids.iter().position(|id| *id == ev.id) {
            drop(mtx.send(defs[i].1.clone()));
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |ev| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: Up,
            ..
        } = ev
        {
            drop(tx.send(task(App::show_window)));
        }
    }));
    let img = icon();
    let (w, h) = img.dimensions();
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(m))
        .with_tooltip("Navify")
        .with_icon(Icon::from_rgba(img.into_raw(), w, h)?)
        .with_menu_on_left_click(cfg!(target_os = "macos"))
        .build()?;
    Ok((Box::new(tray), true))
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn spawn(_: UnboundedSender<Message>) -> Tray {
    anyhow::bail!("This system has no tray support.")
}
