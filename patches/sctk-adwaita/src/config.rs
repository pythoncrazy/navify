use std::sync::OnceLock;

#[derive(Debug, Clone, Default)]
pub struct DesktopConfig {
    pub prefer_dark: Option<bool>,
    pub button_layout: Option<(String, String)>,
    pub titlebar_font: Option<String>,
    pub gtk_theme: Option<String>,
    pub fallback_font_regular: Option<&'static [u8]>,
    pub fallback_font_bold: Option<&'static [u8]>,
    pub draw_title: Option<DrawTitle>,
}

/// Draws a title that has characters outside the title font.
///
/// The inputs are the text, the em size in pixels, and the RGBA color.
/// The result is the width, the height, and the premultiplied RGBA pixels.
pub type DrawTitle = fn(&str, f32, [u8; 4]) -> Option<(u32, u32, Vec<u8>)>;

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
