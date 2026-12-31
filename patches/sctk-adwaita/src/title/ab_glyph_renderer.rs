use std::path::PathBuf;
use std::sync::OnceLock;

use ab_glyph::{
    Font, FontArc, FontVec, Glyph, PxScale, PxScaleFont, ScaleFont, VariableFont, point,
};
use tiny_skia::{Color, IntSize, Pixmap, PremultipliedColorU8};

const CANTARELL: &[u8] = include_bytes!("Cantarell-Regular.ttf");
const DEFAULT_PT: f32 = 11.0;
const DEFAULT_WEIGHT: f32 = 700.0;

#[derive(Debug)]
pub struct AbGlyphTitleText {
    title: String,
    original_px_size: f32,
    size: PxScale,
    color: Color,
    pixmap: Option<Pixmap>,
}

impl AbGlyphTitleText {
    pub fn new(color: Color) -> Self {
        let (font, pt) = title_font();
        let size = font
            .pt_to_px_scale(*pt)
            .unwrap_or(PxScale { x: 19.36, y: 19.36 });

        Self {
            title: String::new(),
            original_px_size: size.x,
            size,
            color,
            pixmap: None,
        }
    }

    pub fn update_scale(&mut self, scale: u32) {
        let new_scale = PxScale::from(self.original_px_size * scale as f32);
        if (self.size.x - new_scale.x).abs() > f32::EPSILON {
            self.size = new_scale;
            self.pixmap = self.render();
        }
    }

    pub fn update_title(&mut self, title: impl Into<String>) {
        let new_title = title.into();
        if new_title != self.title {
            self.title = new_title;
            self.pixmap = self.render();
        }
    }

    pub fn update_color(&mut self, color: Color) {
        if color != self.color {
            self.color = color;
            self.pixmap = self.render();
        }
    }

    pub fn pixmap(&self) -> Option<&Pixmap> {
        self.pixmap.as_ref()
    }

    fn render(&self) -> Option<Pixmap> {
        let (font, pt) = title_font();
        let missing = |c: char| !c.is_control() && font.glyph_id(c).0 == 0;
        if let Some(draw) = crate::config::desktop_config()
            .and_then(|c| c.draw_title)
            .filter(|_| self.title.chars().any(missing))
        {
            let em = pt * 4.0 / 3.0 * self.size.x / self.original_px_size;
            let c = self.color.to_color_u8();
            let color = [c.red(), c.green(), c.blue(), c.alpha()];
            let (w, h, data) = draw(&self.title, em, color)?;
            return Pixmap::from_vec(data, IntSize::from_wh(w, h)?);
        }
        let font = font.as_scaled(self.size);

        let glyphs = self.layout(&font);
        let last_glyph = glyphs.last()?;
        let width = (last_glyph.position.x + font.h_advance(last_glyph.id)).ceil() as u32 + 2;
        let height = font.height().ceil() as u32 + 2;

        let mut pixmap = Pixmap::new(width, height)?;
        let pixels = pixmap.pixels_mut();

        for glyph in glyphs {
            if let Some(outline) = font.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                let left = bounds.min.x as u32;
                let top = bounds.min.y as u32;
                outline.draw(|x, y, c| {
                    let c = c.clamp(0.0, 1.0);
                    let (px_x, px_y) = (left + x + 1, top + y + 1);
                    if px_x >= width || px_y >= height {
                        return;
                    }
                    let pixel = &mut pixels[(px_y * width + px_x) as usize];

                    let old_alpha_u8 = pixel.alpha();
                    let new_alpha = (c + old_alpha_u8 as f32 / 255.0).min(1.0);
                    if let Some(px) = PremultipliedColorU8::from_rgba(
                        (self.color.red() * new_alpha * 255.0) as _,
                        (self.color.green() * new_alpha * 255.0) as _,
                        (self.color.blue() * new_alpha * 255.0) as _,
                        (new_alpha * 255.0) as _,
                    ) {
                        *pixel = px;
                    }
                })
            }
        }

        Some(pixmap)
    }

    fn layout(&self, font: &PxScaleFont<impl Font>) -> Vec<Glyph> {
        let mut caret = point(0.0, font.ascent());
        let mut last_glyph: Option<Glyph> = None;
        let mut target = Vec::new();
        for c in self.title.chars() {
            if c.is_control() {
                continue;
            }
            let mut glyph = font.scaled_glyph(c);
            if let Some(previous) = last_glyph.take() {
                caret.x += font.kern(previous.id, glyph.id);
            }
            glyph.position = caret;

            last_glyph = Some(glyph.clone());
            caret.x += font.h_advance(glyph.id);

            target.push(glyph);
        }
        target
    }
}

fn title_font() -> &'static (FontArc, f32) {
    static FONT: OnceLock<(FontArc, f32)> = OnceLock::new();
    FONT.get_or_init(|| {
        let cfg = crate::config::desktop_config();
        let (family, weight, pt) = match cfg.and_then(|c| c.titlebar_font.as_deref()) {
            Some(spec) if !spec.trim().is_empty() => parse_font_desc(spec),
            _ => (String::new(), DEFAULT_WEIGHT, DEFAULT_PT),
        };
        let font = (!family.is_empty())
            .then(|| find_disk_font(&family, weight))
            .flatten()
            .or_else(|| {
                let bytes = match cfg {
                    Some(c) if weight >= 550.0 => c.fallback_font_bold.or(c.fallback_font_regular),
                    Some(c) => c.fallback_font_regular.or(c.fallback_font_bold),
                    None => None,
                };
                FontArc::try_from_slice(bytes?).ok()
            })
            .unwrap_or_else(|| {
                FontArc::try_from_slice(CANTARELL).expect("embedded Cantarell font is valid")
            });
        (font, pt)
    })
}

fn parse_font_desc(spec: &str) -> (String, f32, f32) {
    let mut parts: Vec<&str> = spec
        .split_whitespace()
        .map(|s| s.trim_end_matches(','))
        .filter(|s| !s.is_empty())
        .collect();
    let pt = parts
        .last()
        .and_then(|s| {
            let (raw, scale) = match s.strip_suffix("px") {
                Some(v) => (v, 0.75),
                None => (s.strip_suffix("pt").unwrap_or(s), 1.0),
            };
            raw.parse::<f32>()
                .ok()
                .map(|v| v * scale)
                .filter(|v| v.is_finite() && (4.0..=72.0).contains(v))
        })
        .map(|v| {
            parts.pop();
            v
        })
        .unwrap_or(DEFAULT_PT);

    let mut weight = None;
    while let Some(&tok) = parts.last() {
        let lower = tok.to_ascii_lowercase();
        let w = match lower.as_str() {
            "thin" | "hairline" => Some(100.0),
            "ultralight" | "ultra-light" | "extralight" | "extra-light" => Some(200.0),
            "light" => Some(300.0),
            "semilight" | "semi-light" | "book" => Some(350.0),
            "regular" | "normal" => Some(400.0),
            "medium" => Some(500.0),
            "semibold" | "semi-bold" | "demibold" | "demi-bold" => Some(600.0),
            "bold" => Some(700.0),
            "ultrabold" | "ultra-bold" | "extrabold" | "extra-bold" => Some(800.0),
            "heavy" | "black" | "ultraheavy" | "ultra-heavy" => Some(900.0),
            _ => None,
        };
        if let Some(mut val) = w {
            parts.pop();
            if let Some(&prev) = parts.last() {
                let adj = match (prev.to_ascii_lowercase().as_str(), val as u32) {
                    ("semi" | "demi", 700) => Some(600.0),
                    ("extra" | "ultra", 700) => Some(800.0),
                    ("semi", 300) => Some(350.0),
                    ("extra" | "ultra", 300) => Some(200.0),
                    ("ultra", 900) => Some(900.0),
                    _ => None,
                };
                if let Some(a) = adj {
                    parts.pop();
                    val = a;
                }
            }
            weight.get_or_insert(val);
            continue;
        }
        let style = matches!(
            lower.as_str(),
            "italic"
                | "oblique"
                | "roman"
                | "condensed"
                | "expanded"
                | "semicondensed"
                | "semi-condensed"
                | "ultracondensed"
                | "extracondensed"
                | "semiexpanded"
                | "extraexpanded"
                | "ultraexpanded"
        );
        if style {
            parts.pop();
            continue;
        }
        break;
    }

    (parts.join(" "), weight.unwrap_or(400.0), pt)
}

fn find_disk_font(family: &str, weight: f32) -> Option<FontArc> {
    let compact: String = family
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if compact.is_empty() {
        return None;
    }
    let kebab = family.to_ascii_lowercase().replace(' ', "-");
    let first_orig = family.split_whitespace().next().unwrap_or(family);
    let first = first_orig.to_ascii_lowercase();

    let mut dirs = Vec::new();
    let user_fonts = std::env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(|d| PathBuf::from(d).join("fonts"))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/fonts")));
    if let Some(base) = user_fonts {
        for sub in ["", kebab.as_str(), first_orig, first.as_str()] {
            dirs.push(if sub.is_empty() {
                base.clone()
            } else {
                base.join(sub)
            });
        }
    }
    for root in ["/usr/share/fonts", "/usr/local/share/fonts"] {
        let base = PathBuf::from(root);
        let subdirs = [
            format!("{kebab}-fonts"),
            kebab.clone(),
            first_orig.to_owned(),
            first.clone(),
            format!("truetype/{first}"),
            format!("opentype/{first}"),
            "TTF".to_owned(),
            "OTF".to_owned(),
            String::new(),
        ];
        for sub in subdirs {
            dirs.push(if sub.is_empty() {
                base.clone()
            } else {
                base.join(sub)
            });
        }
    }
    let mut existing = Vec::new();
    for d in dirs {
        if !existing.contains(&d) && d.is_dir() {
            existing.push(d);
        }
    }
    if existing.is_empty() {
        return None;
    }

    let static_tags: &[&str] = if weight >= 850.0 {
        &["Black", "Heavy", "ExtraBold", "Bold"]
    } else if weight >= 750.0 {
        &["ExtraBold", "Bold"]
    } else if weight >= 650.0 {
        &["Bold", "B"]
    } else if weight >= 550.0 {
        &["SemiBold", "DemiBold", "Medium", "Bold"]
    } else if weight >= 450.0 {
        &["Medium", "Regular"]
    } else if weight <= 350.0 {
        &["Light", "Regular"]
    } else {
        &["Regular", "R"]
    };

    let load = |path: PathBuf, require_var: bool| -> Option<FontArc> {
        let bytes = std::fs::read(path).ok()?;
        let mut font = FontVec::try_from_vec(bytes).ok()?;
        let varied = font.set_variation(b"wght", weight);
        if require_var && !varied && (weight - 400.0).abs() >= 150.0 {
            return None;
        }
        Some(FontArc::new(font))
    };

    for dir in &existing {
        for tag in static_tags {
            for ext in ["ttf", "otf"] {
                if let Some(f) = load(dir.join(format!("{compact}-{tag}.{ext}")), false) {
                    return Some(f);
                }
            }
        }
        for name in [
            format!("{compact}-VF.otf"),
            format!("{compact}-VF.ttf"),
            format!("{compact}Variable.ttf"),
            format!("{compact}-Variable.ttf"),
            format!("{compact}[wdth,wght].ttf"),
            format!("{compact}[wght].ttf"),
            format!("{compact}-Regular.ttf"),
            format!("{compact}-Regular.otf"),
            format!("{compact}.ttf"),
            format!("{compact}.otf"),
        ] {
            if let Some(f) = load(dir.join(name), true) {
                return Some(f);
            }
        }
    }
    None
}
