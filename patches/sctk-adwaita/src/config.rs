use std::process::Command;
use std::sync::OnceLock;

fn setting(group: &str, key: &str) -> Option<String> {
    let output = Command::new("dbus-send")
        .args(["--reply-timeout=100", "--print-reply=literal", "--dest=org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings.Read", group, key])
        .output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

pub(crate) fn prefer_dark() -> bool {
    static DARK: OnceLock<bool> = OnceLock::new();
    *DARK.get_or_init(|| setting("string:org.freedesktop.appearance", "string:color-scheme")
        .is_some_and(|value| value.ends_with("uint32 1")))
}

pub(crate) fn get_button_layout_config() -> Option<(String, String)> {
    let layout = setting("string:org.gnome.desktop.wm.preferences", "string:button-layout")?;
    let (left, right) = layout.split_whitespace().next_back()?.split_once(':')?;
    Some((left.to_owned(), right.to_owned()))
}
