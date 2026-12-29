use std::sync::OnceLock;

#[derive(Debug, Clone, Default)]
pub struct DesktopConfig {
    pub prefer_dark: Option<bool>,
    pub button_layout: Option<(String, String)>,
    pub titlebar_font: Option<String>,
    pub gtk_theme: Option<String>,
    pub fallback_font_regular: Option<&'static [u8]>,
    pub fallback_font_bold: Option<&'static [u8]>,
}

static CONFIG: OnceLock<DesktopConfig> = OnceLock::new();

pub fn set_desktop_config(config: DesktopConfig) {
    let _ = CONFIG.set(config);
}

pub(crate) fn desktop_config() -> Option<&'static DesktopConfig> {
    CONFIG.get()
}

pub(crate) fn prefer_dark() -> bool {
    CONFIG.get().and_then(|c| c.prefer_dark).unwrap_or(true)
}

pub(crate) fn get_button_layout_config() -> Option<(String, String)> {
    CONFIG.get()?.button_layout.clone()
}
