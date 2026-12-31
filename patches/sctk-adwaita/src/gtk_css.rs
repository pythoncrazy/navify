use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use tiny_skia::{Color, ColorU8, Pixmap};

use crate::buttons::ButtonKind;
use crate::theme::{ButtonMetrics, ButtonSprite, ButtonStyle, ColorMap, ColorTheme};

const MAX_IMPORT_DEPTH: usize = 6;
const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;
const MAX_PNG_BYTES: u64 = 512 * 1024;
const MAX_PNG_DIM: u32 = 256;
const MAX_VAR_DEPTH: u8 = 8;

pub(crate) fn resolved_theme(dark: bool) -> ColorTheme {
    static LIGHT: OnceLock<ColorTheme> = OnceLock::new();
    static DARK: OnceLock<ColorTheme> = OnceLock::new();
    let slot = if dark { &DARK } else { &LIGHT };
    slot.get_or_init(|| load_theme(dark)).clone()
}

pub(crate) fn kind_index(kind: ButtonKind) -> usize {
    match kind {
        ButtonKind::Close => 0,
        ButtonKind::Maximize => 1,
        ButtonKind::Minimize => 2,
    }
}

fn load_theme(dark: bool) -> ColorTheme {
    let base = if dark {
        ColorTheme::adwaita_dark()
    } else {
        ColorTheme::adwaita_light()
    };
    let mut files = Vec::new();
    let theme_name = crate::config::desktop_config()
        .and_then(|c| c.gtk_theme.clone())
        .or_else(|| std::env::var("GTK_THEME").ok())
        .and_then(|raw| {
            let name = raw.split(':').next()?.trim();
            (!name.is_empty()).then(|| name.to_owned())
        });
    if let Some(theme) = theme_name {
        if let Some(file) = find_theme_css(&theme, dark) {
            files.push(file);
        }
    }
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(cfg) = cfg {
        for dir in ["gtk-3.0", "gtk-4.0"] {
            let base_dir = cfg.join(dir);
            if base_dir.join("gtk.css").is_file() {
                files.push(base_dir.join("gtk.css"));
            }
            if dark {
                if base_dir.join("gtk-dark.css").is_file() {
                    files.push(base_dir.join("gtk-dark.css"));
                } else if base_dir.join("gtk-Dark.css").is_file() {
                    files.push(base_dir.join("gtk-Dark.css"));
                }
            }
        }
    }
    if files.is_empty() {
        return base;
    }
    let mut state = CssState::default();
    let (mut visited, mut bytes_read) = (HashSet::new(), 0usize);
    for path in files {
        state.load_file(&path, 0, &mut visited, &mut bytes_read);
    }
    state.apply(base, dark)
}

fn find_theme_css(theme: &str, dark: bool) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        roots.push(PathBuf::from(d).join("themes"));
    } else if let Some(h) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(h).join(".local/share/themes"));
    }
    if let Some(h) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(h).join(".themes"));
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    roots.extend(
        data_dirs
            .split(':')
            .filter(|s| !s.is_empty())
            .map(|d| PathBuf::from(d).join("themes")),
    );
    for dir in roots
        .into_iter()
        .map(|r| r.join(theme))
        .filter(|d| d.is_dir())
    {
        for sub in ["gtk-4.0", "gtk-3.0"] {
            let sub_dir = dir.join(sub);
            if dark {
                if sub_dir.join("gtk-dark.css").is_file() {
                    return Some(sub_dir.join("gtk-dark.css"));
                }
                if sub_dir.join("gtk-Dark.css").is_file() {
                    return Some(sub_dir.join("gtk-Dark.css"));
                }
            }
            if sub_dir.join("gtk.css").is_file() {
                return Some(sub_dir.join("gtk.css"));
            }
        }
    }
    None
}

#[derive(Clone)]
enum VarDef {
    Expr(String),
    Resolved(Color),
}

#[derive(Clone)]
struct Slot<T> {
    spec: u8,
    val: Option<T>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self { spec: 0, val: None }
    }
}

impl<T> Slot<T> {
    fn set(&mut self, spec: u8, val: T) {
        if self.val.is_none() || spec >= self.spec {
            self.spec = spec;
            self.val = Some(val);
        }
    }
}

#[derive(Clone)]
enum SpriteSpec {
    None,
    Paths(Option<PathBuf>, Option<PathBuf>),
}

#[derive(Clone, Default)]
struct HeaderRules {
    bg: Slot<String>,
    bg_img: Slot<String>,
    fg: Slot<String>,
    border: Slot<String>,
}

#[derive(Clone, Default)]
struct BtnStateRules {
    bg: Slot<String>,
    fg: Slot<String>,
    sprite: Slot<SpriteSpec>,
}

#[derive(Clone, Default)]
struct BtnRules {
    idle: BtnStateRules,
    hover: BtnStateRules,
    active: BtnStateRules,
}

#[derive(Default)]
struct BtnMetricsRules {
    width: Slot<f32>,
    height: Slot<f32>,
    bg_size: Slot<f32>,
    margin_l: Slot<f32>,
    margin_r: Slot<f32>,
    pad_l: Slot<f32>,
    pad_r: Slot<f32>,
    wc_gap: Slot<f32>,
    wc_edge: Slot<f32>,
    header_pad: Slot<f32>,
}

#[derive(Default)]
struct CssState {
    vars: HashMap<String, VarDef>,
    corner_radius: Slot<u32>,
    header_active: HeaderRules,
    header_inactive: HeaderRules,
    buttons_active: [BtnRules; 3],
    buttons_inactive: [BtnRules; 3],
    metrics: BtnMetricsRules,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Backdrop {
    Both,
    ActiveOnly,
    BackdropOnly,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum BtnState {
    Idle,
    Hover,
    Active,
}

#[derive(Copy, Clone)]
enum Target {
    WindowCorner,
    Headerbar(Backdrop, u8),
    HeaderbarTitle(Backdrop, u8),
    WindowControls(u8),
    Button {
        kind: Option<ButtonKind>,
        backdrop: Backdrop,
        state: BtnState,
        is_image: bool,
        is_positional: bool,
        spec: u8,
    },
}

impl CssState {
    fn load_file(
        &mut self,
        path: &Path,
        depth: usize,
        visited: &mut HashSet<PathBuf>,
        bytes_read: &mut usize,
    ) {
        if depth > MAX_IMPORT_DEPTH {
            return;
        }
        let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !visited.insert(canon) {
            return;
        }
        let Ok(meta) = fs::metadata(path) else { return };
        if !meta.is_file() || meta.len() > MAX_TOTAL_BYTES.saturating_sub(*bytes_read) as u64 {
            return;
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return;
        };
        *bytes_read = bytes_read.saturating_add(raw.len());
        if *bytes_read > MAX_TOTAL_BYTES {
            return;
        }
        let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
        let css = strip_comments(&raw);
        let bytes = css.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b'@' {
                let end = scan_until(bytes, i, b";{");
                let head = css[i..end].trim();
                if end < bytes.len() && bytes[end] == b'{' {
                    i = skip_block(bytes, end);
                    continue;
                }
                i = (end + 1).min(bytes.len());
                let lower = head.to_ascii_lowercase();
                if lower.starts_with("@import") && head.len() > 7 {
                    let rest = head[7..].trim();
                    let raw_rel = find_func_args(rest, "url")
                        .or_else(|| rest.split_whitespace().next())
                        .map(|s| s.trim().trim_matches(['"', '\'']))
                        .unwrap_or("");
                    if !raw_rel.is_empty() && !raw_rel.contains("://") {
                        let p = Path::new(raw_rel);
                        let target = if p.is_absolute() {
                            p.to_path_buf()
                        } else {
                            base_dir.join(p)
                        };
                        self.load_file(&target, depth + 1, visited, bytes_read);
                    }
                } else if lower.starts_with("@define-color") && head.len() > 13 {
                    let rest = head[13..].trim();
                    if let Some(ws) = rest.find(char::is_whitespace) {
                        let (name, expr) = (rest[..ws].trim(), strip_important(&rest[ws..]));
                        if !name.is_empty() && !expr.is_empty() {
                            let val = if expr.contains(&format!("@{name}"))
                                && self.vars.contains_key(name)
                            {
                                eval_color(expr, &self.vars, None, 0)
                                    .map_or_else(|| VarDef::Expr(expr.to_owned()), VarDef::Resolved)
                            } else {
                                VarDef::Expr(expr.to_owned())
                            };
                            self.vars.insert(name.to_owned(), val);
                        }
                    }
                }
                continue;
            }
            let brace = scan_until(bytes, i, b"{");
            if brace >= bytes.len() {
                break;
            }
            let sel_text = css[i..brace].trim();
            let block_end = skip_block(bytes, brace);
            let body_end = if block_end > brace + 1 && bytes.get(block_end - 1) == Some(&b'}') {
                block_end - 1
            } else {
                block_end
            };
            let body = &css[brace + 1..body_end];
            i = block_end;
            let targets: Vec<Target> = split_top(sel_text, Some(b','))
                .into_iter()
                .filter_map(|s| match_selector(s.trim()))
                .collect();
            if targets.is_empty() {
                continue;
            }
            for decl in split_top(body, Some(b';')) {
                let Some((p, v)) = decl.split_once(':') else {
                    continue;
                };
                let (prop, val) = (p.trim().to_ascii_lowercase(), strip_important(v));
                if !prop.is_empty() && !val.is_empty() {
                    for &target in &targets {
                        self.apply_decl(target, &prop, val, base_dir);
                    }
                }
            }
        }
    }

    fn apply_decl(&mut self, target: Target, prop: &str, val: &str, base_dir: &Path) {
        let parse_radius = || -> Option<u32> {
            let tok = val.split_whitespace().next()?;
            let v: f32 = (!tok.ends_with('%'))
                .then(|| tok.strip_suffix("px").unwrap_or(tok).parse().ok())??;
            (v.is_finite() && v >= 0.0).then(|| (v.round() as u32).min(20))
        };
        let has_grad = |s: &str| {
            let l = s.to_ascii_lowercase();
            l.contains("linear-gradient(")
                || l.contains("radial-gradient(")
                || l.contains("-gtk-gradient(")
        };
        let has_url = |s: &str| {
            let l = s.to_ascii_lowercase();
            l.contains("url(") || l.contains("-gtk-scaled(")
        };
        match target {
            Target::WindowCorner => {
                if matches!(prop, "border-radius" | "border-top-left-radius") {
                    if let Some(r) = parse_radius() {
                        self.corner_radius.set(1, r);
                    }
                }
            }
            Target::Headerbar(backdrop, spec) => {
                if backdrop != Backdrop::BackdropOnly {
                    if matches!(prop, "border-radius" | "border-top-left-radius") {
                        if let Some(r) = parse_radius() {
                            self.corner_radius.set(2, r);
                        }
                    }
                    match prop {
                        "padding" => {
                            if let Some((l, r)) = parse_box_horiz(val) {
                                self.metrics.header_pad.set(spec, l.max(r));
                            }
                        }
                        "padding-left" | "padding-right" | "padding-start" | "padding-end" => {
                            if let Some(v) = parse_px(val) {
                                self.metrics.header_pad.set(spec, v);
                            }
                        }
                        _ => {}
                    }
                }
                let h = if backdrop == Backdrop::BackdropOnly {
                    &mut self.header_inactive
                } else {
                    &mut self.header_active
                };
                match prop {
                    "background-color" => h.bg.set(spec, val.to_owned()),
                    "background" if !val.eq_ignore_ascii_case("none") && !has_url(val) => {
                        h.bg.set(spec, val.to_owned());
                        h.bg_img.set(spec, "none".to_owned());
                    }
                    "background-image" if val.eq_ignore_ascii_case("none") || has_grad(val) => {
                        h.bg_img.set(spec, val.to_owned());
                    }
                    "color" => h.fg.set(spec, val.to_owned()),
                    "border-bottom-color" | "border-color" | "border-bottom" => {
                        h.border.set(spec, val.to_owned());
                    }
                    _ => {}
                }
            }
            Target::HeaderbarTitle(backdrop, spec) if prop == "color" => {
                let h = if backdrop == Backdrop::BackdropOnly {
                    &mut self.header_inactive
                } else {
                    &mut self.header_active
                };
                h.fg.set(spec, val.to_owned());
            }
            Target::HeaderbarTitle(..) => {}
            Target::WindowControls(spec) => match prop {
                "border-spacing" => {
                    if let Some(v) = val.split_whitespace().next().and_then(parse_px) {
                        if v >= 0.0 {
                            self.metrics.wc_gap.set(spec, v);
                        }
                    }
                }
                "gap" => {
                    let mut toks = val.split_whitespace();
                    let first = toks.next().and_then(parse_px);
                    let second = toks.next().and_then(parse_px);
                    if let Some(v) = second.or(first) {
                        if v >= 0.0 {
                            self.metrics.wc_gap.set(spec, v);
                        }
                    }
                }
                "column-gap" => {
                    if let Some(v) = parse_px(val) {
                        if v >= 0.0 {
                            self.metrics.wc_gap.set(spec, v);
                        }
                    }
                }
                "margin" | "padding" => {
                    if let Some((l, r)) = parse_box_horiz(val) {
                        let edge = l.max(r);
                        if edge > 0.0 {
                            self.metrics.wc_edge.set(spec, edge);
                        }
                    }
                }
                "margin-left" | "margin-right" | "margin-start" | "margin-end" | "padding-left"
                | "padding-right" | "padding-start" | "padding-end" => {
                    if let Some(v) = parse_px(val) {
                        if v > 0.0 {
                            self.metrics.wc_edge.set(spec, v);
                        }
                    }
                }
                _ => {}
            },
            Target::Button {
                kind,
                backdrop,
                state,
                is_image,
                is_positional,
                spec,
            } => {
                if state == BtnState::Idle && backdrop != Backdrop::BackdropOnly && !is_positional {
                    let size_px = |s: &str| {
                        s.split_whitespace()
                            .next()
                            .and_then(parse_px)
                            .filter(|v| (8.0..=32.0).contains(v))
                    };
                    match prop {
                        "min-width" | "width" => {
                            if let Some(v) = size_px(val) {
                                self.metrics.width.set(spec, v);
                            }
                        }
                        "min-height" | "height" => {
                            if let Some(v) = size_px(val) {
                                self.metrics.height.set(spec, v);
                            }
                        }
                        "background-size" => {
                            if let Some(v) = size_px(val) {
                                self.metrics.bg_size.set(spec, v);
                            }
                        }
                        "margin" if !is_image => {
                            if let Some((l, r)) = parse_box_horiz(val) {
                                self.metrics.margin_l.set(spec, l);
                                self.metrics.margin_r.set(spec, r);
                            }
                        }
                        "margin-left" | "margin-start" if !is_image => {
                            if let Some(v) = parse_px(val) {
                                self.metrics.margin_l.set(spec, v);
                            }
                        }
                        "margin-right" | "margin-end" if !is_image => {
                            if let Some(v) = parse_px(val) {
                                self.metrics.margin_r.set(spec, v);
                            }
                        }
                        "padding" if !is_image => {
                            if let Some((l, r)) = parse_box_horiz(val) {
                                self.metrics.pad_l.set(spec, l);
                                self.metrics.pad_r.set(spec, r);
                            }
                        }
                        "padding-left" | "padding-start" if !is_image => {
                            if let Some(v) = parse_px(val) {
                                self.metrics.pad_l.set(spec, v);
                            }
                        }
                        "padding-right" | "padding-end" if !is_image => {
                            if let Some(v) = parse_px(val) {
                                self.metrics.pad_r.set(spec, v);
                            }
                        }
                        _ => {}
                    }
                }
                let indices: &[usize] = match kind {
                    Some(k) => &[kind_index(k)],
                    None => &[0, 1, 2],
                };
                let sprite = matches!(prop, "background-image" | "background")
                    .then(|| parse_sprite(val, base_dir))
                    .flatten();
                let bg = match prop {
                    "background-color" => Some(val.to_owned()),
                    "background" if val.eq_ignore_ascii_case("none") => {
                        Some("transparent".to_owned())
                    }
                    "background" if sprite.is_none() && !has_url(val) => Some(val.to_owned()),
                    "background-image" if sprite.is_none() && has_grad(val) => Some(val.to_owned()),
                    _ => None,
                };
                let fg = (prop == "color").then(|| val.to_owned());
                if sprite.is_none() && bg.is_none() && fg.is_none() {
                    return;
                }
                let apply = |rules: &mut BtnRules| {
                    let slot = match state {
                        BtnState::Idle => &mut rules.idle,
                        BtnState::Hover => &mut rules.hover,
                        BtnState::Active => &mut rules.active,
                    };
                    if let Some(ref sp) = sprite {
                        slot.sprite.set(spec, sp.clone());
                    }
                    if let Some(ref c) = bg {
                        slot.bg.set(spec, c.clone());
                    }
                    if let Some(ref c) = fg {
                        slot.fg.set(spec, c.clone());
                    }
                };
                for &idx in indices {
                    if backdrop != Backdrop::BackdropOnly {
                        apply(&mut self.buttons_active[idx]);
                    }
                    if backdrop != Backdrop::ActiveOnly {
                        apply(&mut self.buttons_inactive[idx]);
                    }
                }
            }
        }
    }

    fn apply(self, mut theme: ColorTheme, dark: bool) -> ColorTheme {
        if let Some(r) = self.corner_radius.val {
            theme.corner_radius = r.min(20);
        }
        let var = |names: &[&str]| {
            names
                .iter()
                .find_map(|n| eval_color(&format!("@{n}"), &self.vars, None, 0))
        };
        let bg_slot = |s: &Slot<String>, cur: Option<Color>| {
            s.val
                .as_deref()
                .and_then(|v| eval_bg_color(v, &self.vars, cur))
        };
        let fg_slot = |s: &Slot<String>, cur: Option<Color>| {
            s.val
                .as_deref()
                .and_then(|v| eval_color(v, &self.vars, cur, 0))
        };
        let border_slot = |s: &Slot<String>| {
            let v = strip_important(s.val.as_deref()?);
            if v.eq_ignore_ascii_case("none") || v == "0" {
                return Some(Color::TRANSPARENT);
            }
            eval_color(v, &self.vars, None, 0).or_else(|| {
                split_top(v, None)
                    .into_iter()
                    .find_map(|t| eval_color(t, &self.vars, None, 0))
            })
        };
        let base_bg = var(&["window_bg_color", "theme_bg_color"])
            .filter(|c| c.alpha() > 0.0)
            .unwrap_or(if dark {
                Color::from_rgba8(30, 30, 30, 255)
            } else {
                Color::from_rgba8(245, 245, 245, 255)
            });
        let compose = |b: Option<Color>, g: Option<Color>| match (b, g) {
            (Some(b), Some(g)) => Some(opaque_over(g, opaque_over(b, base_bg))),
            (Some(b), None) => Some(opaque_over(b, base_bg)),
            (None, Some(g)) => Some(opaque_over(g, base_bg)),
            (None, None) => None,
        };

        let def_abg = var(&["headerbar_bg_color", "window_bg_color", "theme_bg_color"]);
        let def_ibg = var(&[
            "headerbar_backdrop_color",
            "theme_unfocused_bg_color",
            "window_bg_color",
        ])
        .or(def_abg);
        let def_afg = var(&["headerbar_fg_color", "window_fg_color", "theme_fg_color"]);
        let def_aborder = var(&["headerbar_border_color", "headerbar_shade_color", "borders"]);

        let abg = compose(
            bg_slot(&self.header_active.bg, None).or(def_abg),
            bg_slot(&self.header_active.bg_img, None),
        );
        let ibg = compose(
            bg_slot(&self.header_inactive.bg, None).or(def_ibg),
            bg_slot(&self.header_inactive.bg_img, None),
        )
        .or(abg);
        let afg = fg_slot(&self.header_active.fg, None).or(def_afg);
        let ifg =
            fg_slot(&self.header_inactive.fg, None).or_else(|| var(&["theme_unfocused_fg_color"]));

        if let Some(c) = abg {
            theme.active.headerbar = c;
        }
        if let Some(c) = ibg {
            theme.inactive.headerbar = c;
        }
        if let Some(c) = afg {
            let s = opaque_over(c, theme.active.headerbar);
            theme.active.font_color = s;
            theme.active.button_icon = s;
        }
        if let Some(c) = ifg {
            let s = opaque_over(c, theme.inactive.headerbar);
            theme.inactive.font_color = s;
            theme.inactive.button_icon = s;
        } else if afg.is_some() || ibg.is_some() {
            let m = mix_color(theme.inactive.headerbar, theme.active.font_color, 0.55);
            theme.inactive.font_color = m;
            theme.inactive.button_icon = m;
        }
        if abg.is_some() || afg.is_some() {
            theme.active.button_idle =
                mix_color(theme.active.headerbar, theme.active.font_color, 0.10);
            theme.active.button_hover =
                mix_color(theme.active.headerbar, theme.active.font_color, 0.15);
        }
        if ibg.is_some() || ifg.is_some() || afg.is_some() {
            theme.inactive.button_idle =
                mix_color(theme.inactive.headerbar, theme.inactive.font_color, 0.08);
            theme.inactive.button_hover =
                mix_color(theme.inactive.headerbar, theme.inactive.font_color, 0.16);
        }

        let apply_border = |dst: &mut ColorMap, b: Option<Color>, bg_changed: bool| {
            if let Some(c) = b {
                dst.border_color = if c.alpha() == 0.0 {
                    Color::TRANSPARENT
                } else {
                    opaque_over(c, dst.headerbar)
                };
            } else if bg_changed {
                dst.border_color = mix_color(dst.headerbar, dst.font_color, 0.08);
            }
        };
        apply_border(
            &mut theme.active,
            border_slot(&self.header_active.border).or(def_aborder),
            abg.is_some(),
        );
        apply_border(
            &mut theme.inactive,
            border_slot(&self.header_inactive.border)
                .or_else(|| var(&["unfocused_borders"]).or(def_aborder)),
            ibg.is_some(),
        );

        let mut png_cache = HashMap::new();
        for (map, rules) in [
            (&mut theme.active, &self.buttons_active),
            (&mut theme.inactive, &self.buttons_inactive),
        ] {
            let cur = Some(map.font_color);
            for (dst, src) in map.buttons.iter_mut().zip(rules.iter()) {
                let state_bg = |s: &Slot<String>, min_spec: u8| {
                    (s.spec >= min_spec).then(|| bg_slot(s, cur)).flatten()
                };
                let state_fg = |s: &Slot<String>, min_spec: u8| {
                    (s.spec >= min_spec).then(|| fg_slot(s, cur)).flatten()
                };
                let state_sprite =
                    |s: &Slot<SpriteSpec>, min_spec: u8, cache: &mut HashMap<_, _>| {
                        if s.spec >= min_spec {
                            resolve_sprite(s.val.as_ref(), cache)
                        } else {
                            ButtonSprite::default()
                        }
                    };
                let idle_bg = bg_slot(&src.idle.bg, cur);
                let hover_bg = state_bg(&src.hover.bg, src.idle.bg.spec);
                let active_bg = state_bg(&src.active.bg, src.hover.bg.spec.max(src.idle.bg.spec));
                let icon = fg_slot(&src.idle.fg, cur);
                let hover_icon = state_fg(&src.hover.fg, src.idle.fg.spec);
                let active_icon = state_fg(&src.active.fg, src.hover.fg.spec.max(src.idle.fg.spec));
                let idle_sprite = resolve_sprite(src.idle.sprite.val.as_ref(), &mut png_cache);
                let hover_sprite =
                    state_sprite(&src.hover.sprite, src.idle.sprite.spec, &mut png_cache);
                let active_sprite = state_sprite(
                    &src.active.sprite,
                    src.hover.sprite.spec.max(src.idle.sprite.spec),
                    &mut png_cache,
                );
                *dst = ButtonStyle {
                    idle_bg,
                    hover_bg,
                    active_bg,
                    icon,
                    hover_icon,
                    active_icon,
                    idle_sprite,
                    hover_sprite,
                    active_sprite,
                };
            }
        }

        let sprite_size = theme
            .active
            .buttons
            .iter()
            .filter_map(|b| {
                let sp = if b.idle_sprite.s1.is_some() || b.idle_sprite.s2.is_some() {
                    &b.idle_sprite
                } else {
                    &b.hover_sprite
                };
                sp.s1
                    .as_deref()
                    .map(|p| p.width() as f32)
                    .or_else(|| sp.s2.as_deref().map(|p| p.width() as f32 / 2.0))
            })
            .filter(|w| (8.0..=32.0).contains(w))
            .reduce(f32::max);
        let m = &self.metrics;
        let css_size = match (m.width.val, m.height.val) {
            (Some(w), Some(h)) => Some(w.min(h)),
            (w, h) => w.or(h).or(m.bg_size.val),
        }
        .map(|v| v.clamp(12.0, 26.0));
        let size = match (sprite_size, css_size) {
            (Some(sw), _) if sw <= 22.0 => sw.clamp(12.0, 26.0),
            (_, Some(cw)) => cw,
            (Some(sw), None) => sw.clamp(12.0, 26.0),
            (None, None) => ButtonMetrics::adwaita().size,
        };
        let compact = size <= 22.0;

        let btn_margin = match (m.margin_l.val, m.margin_r.val) {
            (Some(l), Some(r)) => Some(l + r),
            (Some(v), None) | (None, Some(v)) => Some(v * 2.0),
            (None, None) => None,
        };
        let btn_pad = match (m.pad_l.val, m.pad_r.val) {
            (Some(l), Some(r)) => Some(l + r),
            (Some(v), None) | (None, Some(v)) => Some(v * 2.0),
            (None, None) => None,
        };
        let raw_gap = match (m.wc_gap.val, btn_margin) {
            (Some(g), Some(bm)) => Some(g + bm.max(0.0)),
            (Some(g), None) => Some(g),
            (None, Some(bm)) => Some(bm),
            (None, None) => None,
        }
        .filter(|&g| g > 0.0)
        .or_else(|| compact.then_some(btn_pad).flatten().filter(|&p| p > 0.0));
        let spacing = match raw_gap {
            Some(g) => g.clamp(4.0, 14.0),
            None if compact => (22.0 - size).clamp(6.0, 8.0),
            None => ButtonMetrics::adwaita().spacing,
        };

        let btn_side = btn_margin.map(|bm| (bm / 2.0).max(0.0)).unwrap_or(0.0);
        let raw_edge = match (m.header_pad.val, m.wc_edge.val) {
            (Some(hp), Some(we)) => Some(hp + we + btn_side),
            (Some(hp), None) => Some(hp + btn_side),
            (None, Some(we)) => Some(we + btn_side),
            (None, None) => None,
        }
        .filter(|&e| e > 0.0);
        let min_edge = if compact { 12.0 } else { 8.0 };
        let edge_margin = match raw_edge {
            Some(e) => e.clamp(min_edge, 16.0),
            None => min_edge,
        };
        theme.button_metrics = ButtonMetrics {
            size,
            spacing,
            edge_margin,
        };
        theme
    }
}

fn resolve_sprite(
    spec: Option<&SpriteSpec>,
    cache: &mut HashMap<PathBuf, Option<Arc<Pixmap>>>,
) -> ButtonSprite {
    let Some(SpriteSpec::Paths(p1, p2)) = spec else {
        return ButtonSprite::default();
    };
    let mut load = |p: &Option<PathBuf>| -> Option<Arc<Pixmap>> {
        let path = p.as_ref()?;
        cache
            .entry(path.clone())
            .or_insert_with(|| decode_png(path).map(Arc::new))
            .clone()
    };
    ButtonSprite {
        s1: load(p1),
        s2: load(p2),
    }
}

fn decode_png(path: &Path) -> Option<Pixmap> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_PNG_BYTES {
        return None;
    }
    let mut decoder = png::Decoder::new(Cursor::new(fs::read(path).ok()?));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_len = reader.output_buffer_size()?;
    if buf_len > (MAX_PNG_DIM * MAX_PNG_DIM * 4) as usize {
        return None;
    }
    let mut buf = vec![0u8; buf_len];
    let info = reader.next_frame(&mut buf).ok()?;
    if !(1..=MAX_PNG_DIM).contains(&info.width) || !(1..=MAX_PNG_DIM).contains(&info.height) {
        return None;
    }
    let data = &buf[..info.buffer_size()];
    let mut pixmap = Pixmap::new(info.width, info.height)?;
    let dst = pixmap.pixels_mut();
    match info.color_type {
        png::ColorType::Rgba => dst
            .iter_mut()
            .zip(data.chunks_exact(4))
            .for_each(|(p, c)| *p = ColorU8::from_rgba(c[0], c[1], c[2], c[3]).premultiply()),
        png::ColorType::Rgb => dst
            .iter_mut()
            .zip(data.chunks_exact(3))
            .for_each(|(p, c)| *p = ColorU8::from_rgba(c[0], c[1], c[2], 255).premultiply()),
        png::ColorType::GrayscaleAlpha => dst
            .iter_mut()
            .zip(data.chunks_exact(2))
            .for_each(|(p, c)| *p = ColorU8::from_rgba(c[0], c[0], c[0], c[1]).premultiply()),
        png::ColorType::Grayscale => dst
            .iter_mut()
            .zip(data.iter())
            .for_each(|(p, &g)| *p = ColorU8::from_rgba(g, g, g, 255).premultiply()),
        png::ColorType::Indexed => return None,
    }
    Some(pixmap)
}

fn match_selector(sel: &str) -> Option<Target> {
    if sel.is_empty() || sel.contains(['+', '~']) {
        return None;
    }
    let lower = sel.to_ascii_lowercase();
    let mut cleaned = String::with_capacity(lower.len());
    let (mut not_backdrop, mut not_hover, mut not_active) = (false, false, false);
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find(":not(") {
        cleaned.push_str(&rest[..pos]);
        let open = pos + 4;
        let close = find_matching_paren(rest, open).unwrap_or(rest.len());
        match rest[open + 1..close].trim() {
            ":backdrop" => not_backdrop = true,
            ":hover" => not_hover = true,
            ":active" => not_active = true,
            _ => {}
        }
        rest = if close < rest.len() {
            &rest[close + 1..]
        } else {
            ""
        };
    }
    cleaned.push_str(rest);

    const BAD_PSEUDO: &[&str] = &[
        ":disabled",
        ":insensitive",
        ":checked",
        ":selected",
        ":drop",
        ":indeterminate",
        ":focus-visible",
        ":empty",
    ];
    const BAD_CLASS: &[&str] = &[
        "maximized",
        "tiled",
        "fullscreen",
        "solid-csd",
        "popup",
        "tooltip",
        "osd",
        "menu",
        "popover",
        "suggested-action",
        "destructive-action",
        "selection-mode",
        "devel",
        "flat",
        "linked",
        "appmenu",
        "icon",
        "sidebar",
        "view",
        "unified",
        "tiled-top",
        "tiled-bottom",
        "tiled-left",
        "tiled-right",
    ];
    const BAD_TAG: &[&str] = &[
        "dialog",
        "messagedialog",
        "filechooser",
        "infobar",
        "actionbar",
        "notebook",
        "treeview",
        "listview",
        "entry",
        "searchbar",
        "scrollbar",
        "progressbar",
        "scale",
        "switch",
        "checkbutton",
        "radiobutton",
        "spinbutton",
        "combobox",
        "dropdown",
        "expander",
        "calendar",
        "statusbar",
        "pathbar",
        "stackswitcher",
        "placessidebar",
        "tooltip",
        "popover",
        "menu",
        "menubar",
    ];
    if BAD_PSEUDO.iter().any(|p| has_token(&cleaned, p)) {
        return None;
    }
    let segs: Vec<&str> = cleaned
        .split(|c: char| c.is_whitespace() || c == '>')
        .filter(|s| !s.is_empty())
        .collect();
    if segs.is_empty()
        || segs.iter().any(|s| {
            BAD_CLASS.iter().any(|c| has_class(s, c)) || BAD_TAG.iter().any(|t| has_tag(s, t))
        })
    {
        return None;
    }

    let &last = segs.last()?;
    let backdrop = if segs.iter().any(|s| has_token(s, ":backdrop")) {
        Backdrop::BackdropOnly
    } else if not_backdrop {
        Backdrop::ActiveOnly
    } else {
        Backdrop::Both
    };
    let is_image = has_tag(last, "image");
    let btn_seg = if is_image {
        *segs.get(segs.len().checked_sub(2)?)?
    } else {
        last
    };
    let has_wc = segs
        .iter()
        .any(|s| has_tag(s, "windowcontrols") || has_class(s, "windowcontrols"));
    let has_header = segs
        .iter()
        .any(|s| has_tag(s, "headerbar") || has_class(s, "titlebar"));
    let btn_kind = if has_class(btn_seg, "close") {
        Some(ButtonKind::Close)
    } else if has_class(btn_seg, "maximize") {
        Some(ButtonKind::Maximize)
    } else if has_class(btn_seg, "minimize") {
        Some(ButtonKind::Minimize)
    } else {
        None
    };
    if has_class(btn_seg, "titlebutton")
        || (has_wc && (has_tag(btn_seg, "button") || btn_kind.is_some()))
        || (has_header && has_tag(btn_seg, "button") && btn_kind.is_some())
    {
        let wc_hover = segs.iter().any(|s| {
            (has_tag(s, "windowcontrols") || has_class(s, "windowcontrols"))
                && has_token(s, ":hover")
        });
        let state = if !not_active && (has_token(btn_seg, ":active") || has_token(last, ":active"))
        {
            BtnState::Active
        } else if !not_hover
            && (has_token(btn_seg, ":hover") || has_token(last, ":hover") || wc_hover)
        {
            BtnState::Hover
        } else {
            BtnState::Idle
        };
        let is_positional = has_token(btn_seg, ":first-child")
            || has_token(btn_seg, ":last-child")
            || has_token(btn_seg, ":only-child");
        let spec = ((btn_kind.is_some() as u8) << 3)
            | (((backdrop != Backdrop::Both) as u8) << 2)
            | (((state != BtnState::Idle) as u8) << 1)
            | (is_image as u8);
        return Some(Target::Button {
            kind: btn_kind,
            backdrop,
            state,
            is_image,
            is_positional,
            spec,
        });
    }
    if is_image || has_token(last, ":hover") || has_token(last, ":active") {
        return None;
    }
    if (has_tag(last, "windowcontrols") || has_class(last, "windowcontrols"))
        && backdrop != Backdrop::BackdropOnly
    {
        let spec = 1 + (has_header as u8);
        return Some(Target::WindowControls(spec));
    }
    if has_tag(last, "headerbar") || has_class(last, "titlebar") {
        let spec =
            1 + ((backdrop != Backdrop::Both) as u8) * 2 + (has_tag(last, "headerbar") as u8);
        return Some(Target::Headerbar(backdrop, spec));
    }
    let ancestors = &segs[..segs.len() - 1];
    if ancestors
        .iter()
        .any(|s| has_tag(s, "headerbar") || has_class(s, "titlebar"))
        && !ancestors.iter().any(|s| {
            has_tag(s, "button") || has_class(s, "titlebutton") || has_tag(s, "windowcontrols")
        })
        && (has_class(last, "title") || has_tag(last, "label"))
        && !has_class(last, "subtitle")
    {
        return Some(Target::HeaderbarTitle(
            backdrop,
            2 + ((backdrop != Backdrop::Both) as u8) * 2,
        ));
    }
    (segs.len() == 1
        && ((has_tag(last, "window") && has_class(last, "csd"))
            || has_class(last, "window-frame")
            || has_tag(last, "decoration")))
    .then_some(Target::WindowCorner)
}

fn has_tag(seg: &str, tag: &str) -> bool {
    let end = seg
        .find(|c: char| matches!(c, '.' | ':' | '#' | '['))
        .unwrap_or(seg.len());
    &seg[..end] == tag
}

fn has_class(seg: &str, cls: &str) -> bool {
    let mut i = 0;
    while let Some(pos) = seg[i..].find('.') {
        let rest = &seg[i + pos + 1..];
        let end = rest
            .find(|c: char| matches!(c, '.' | ':' | '#' | '['))
            .unwrap_or(rest.len());
        if &rest[..end] == cls {
            return true;
        }
        i += pos + 1 + end;
    }
    false
}

fn has_token(seg: &str, tok: &str) -> bool {
    let mut i = 0;
    while let Some(pos) = seg[i..].find(tok) {
        let after = i + pos + tok.len();
        if after >= seg.len()
            || matches!(
                seg.as_bytes()[after],
                b'.' | b':' | b'#' | b'[' | b' ' | b'\t' | b'>' | b'('
            )
        {
            return true;
        }
        i = after;
    }
    false
}

fn parse_px(tok: &str) -> Option<f32> {
    let t = tok.trim();
    if t == "0" {
        return Some(0.0);
    }
    let (raw, scale) = if let Some(n) = t.strip_suffix("px") {
        (n, 1.0)
    } else if let Some(n) = t.strip_suffix("pt") {
        (n, 4.0 / 3.0)
    } else if let Some(n) = t.strip_suffix("rem").or_else(|| t.strip_suffix("em")) {
        (n, 14.0)
    } else {
        return None;
    };
    raw.parse::<f32>()
        .ok()
        .map(|v| v * scale)
        .filter(|v| v.is_finite())
}

fn parse_box_horiz(val: &str) -> Option<(f32, f32)> {
    let toks: Vec<f32> = val
        .split_whitespace()
        .map(parse_px)
        .collect::<Option<_>>()?;
    match toks.as_slice() {
        [a] => Some((*a, *a)),
        [_, h] | [_, h, _] => Some((*h, *h)),
        [_, r, _, l] => Some((*l, *r)),
        _ => None,
    }
}

fn eval_color(
    expr: &str,
    vars: &HashMap<String, VarDef>,
    cur: Option<Color>,
    depth: u8,
) -> Option<Color> {
    if depth >= MAX_VAR_DEPTH {
        return None;
    }
    let s = strip_important(expr);
    if s.is_empty() {
        return None;
    }
    if let Some(name) = s.strip_prefix('@') {
        return match vars.get(name.trim())? {
            VarDef::Resolved(c) => Some(*c),
            VarDef::Expr(e) => eval_color(e, vars, cur, depth + 1),
        };
    }
    if let Some(hex) = s.strip_prefix('#') {
        let hv = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        };
        let b = hex.as_bytes();
        let (r, g, bl, a) = match b.len() {
            3 => (hv(b[0])? * 17, hv(b[1])? * 17, hv(b[2])? * 17, 255),
            4 => (
                hv(b[0])? * 17,
                hv(b[1])? * 17,
                hv(b[2])? * 17,
                hv(b[3])? * 17,
            ),
            6 => (
                (hv(b[0])? << 4) | hv(b[1])?,
                (hv(b[2])? << 4) | hv(b[3])?,
                (hv(b[4])? << 4) | hv(b[5])?,
                255,
            ),
            8 => (
                (hv(b[0])? << 4) | hv(b[1])?,
                (hv(b[2])? << 4) | hv(b[3])?,
                (hv(b[4])? << 4) | hv(b[5])?,
                (hv(b[6])? << 4) | hv(b[7])?,
            ),
            _ => return None,
        };
        return Some(Color::from_rgba8(r, g, bl, a));
    }
    if let Some(inner) = func_args(s, "rgba").or_else(|| func_args(s, "rgb")) {
        let (rgb_part, slash_a) = inner
            .split_once('/')
            .map_or((inner, None), |(l, r)| (l, Some(r.trim())));
        let parts: Vec<&str> = if rgb_part.contains(',') {
            rgb_part
                .split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .collect()
        } else {
            rgb_part.split_whitespace().collect()
        };
        if !(3..=4).contains(&parts.len()) {
            return None;
        }
        let ch = |t: &str, div: f32| -> Option<f32> {
            let v = match t.strip_suffix('%') {
                Some(p) => p.trim().parse::<f32>().ok()? / 100.0,
                None => t.parse::<f32>().ok()? / div,
            };
            Some(v.clamp(0.0, 1.0))
        };
        let a = match slash_a.or_else(|| parts.get(3).copied()) {
            Some(t) => ch(t, 1.0)?,
            None => 1.0,
        };
        return Color::from_rgba(
            ch(parts[0], 255.0)?,
            ch(parts[1], 255.0)?,
            ch(parts[2], 255.0)?,
            a,
        );
    }
    if let Some(inner) = func_args(s, "alpha") {
        let a = split_top(inner, Some(b','));
        let c = (a.len() == 2)
            .then(|| eval_color(a[0], vars, cur, depth + 1))
            .flatten()?;
        let f: f32 = a[1].trim().parse().ok()?;
        return Color::from_rgba(
            c.red(),
            c.green(),
            c.blue(),
            (c.alpha() * f).clamp(0.0, 1.0),
        );
    }
    if let Some(inner) = func_args(s, "mix") {
        let a = split_top(inner, Some(b','));
        if a.len() != 3 {
            return None;
        }
        return Some(mix_color(
            eval_color(a[0], vars, cur, depth + 1)?,
            eval_color(a[1], vars, cur, depth + 1)?,
            a[2].trim().parse::<f32>().ok()?.clamp(0.0, 1.0),
        ));
    }
    if let Some(inner) = func_args(s, "color-mix") {
        let a = split_top(inner, Some(b','));
        if a.len() != 3 {
            return None;
        }
        let parse_stop = |part: &str| -> Option<(Color, Option<f32>)> {
            let mut color = None;
            let mut pct = None;
            for tok in split_top(part, None) {
                if let Some(p) = tok.strip_suffix('%') {
                    pct = p
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|v| (v / 100.0).clamp(0.0, 1.0));
                } else {
                    color = eval_color(tok, vars, cur, depth + 1);
                }
            }
            Some((color?, pct))
        };
        let (c1, p1) = parse_stop(a[1])?;
        let (c2, p2) = parse_stop(a[2])?;
        let (w1, w2) = match (p1, p2) {
            (Some(x), Some(y)) => (x, y),
            (Some(x), None) => (x, 1.0 - x),
            (None, Some(y)) => (1.0 - y, y),
            (None, None) => (0.5, 0.5),
        };
        let sum = w1 + w2;
        if sum <= f32::EPSILON {
            return None;
        }
        let (n1, n2, alpha_mul) = if sum < 1.0 {
            (w1 / sum, w2 / sum, sum)
        } else {
            (w1 / sum, w2 / sum, 1.0)
        };
        let a1 = c1.alpha() * n1;
        let a2 = c2.alpha() * n2;
        let out_a = (a1 + a2).clamp(0.0, 1.0);
        if out_a <= f32::EPSILON {
            return Some(Color::TRANSPARENT);
        }
        return Color::from_rgba(
            ((c1.red() * a1 + c2.red() * a2) / out_a).clamp(0.0, 1.0),
            ((c1.green() * a1 + c2.green() * a2) / out_a).clamp(0.0, 1.0),
            ((c1.blue() * a1 + c2.blue() * a2) / out_a).clamp(0.0, 1.0),
            (out_a * alpha_mul).clamp(0.0, 1.0),
        );
    }
    if let Some(inner) = func_args(s, "shade") {
        let a = split_top(inner, Some(b','));
        let c = (a.len() == 2)
            .then(|| eval_color(a[0], vars, cur, depth + 1))
            .flatten()?;
        return Some(shade_color(c, a[1].trim().parse().ok()?));
    }
    if let Some(inner) = func_args(s, "lighter") {
        return Some(shade_color(eval_color(inner, vars, cur, depth + 1)?, 1.3));
    }
    if let Some(inner) = func_args(s, "darker") {
        return Some(shade_color(eval_color(inner, vars, cur, depth + 1)?, 0.7));
    }
    match s.to_ascii_lowercase().as_str() {
        "currentcolor" => cur,
        "transparent" => Some(Color::TRANSPARENT),
        "white" => Some(Color::WHITE),
        "black" => Some(Color::BLACK),
        "red" => Some(Color::from_rgba8(255, 0, 0, 255)),
        "green" => Some(Color::from_rgba8(0, 128, 0, 255)),
        "blue" => Some(Color::from_rgba8(0, 0, 255, 255)),
        "gray" | "grey" => Some(Color::from_rgba8(128, 128, 128, 255)),
        "silver" => Some(Color::from_rgba8(192, 192, 192, 255)),
        _ => None,
    }
}

fn eval_bg_color(val: &str, vars: &HashMap<String, VarDef>, cur: Option<Color>) -> Option<Color> {
    let s = strip_important(val);
    if let Some(c) = eval_color(s, vars, cur, 0) {
        return Some(c);
    }
    for name in ["linear-gradient", "radial-gradient", "-gtk-gradient"] {
        if let Some(inner) = find_func_args(s, name) {
            for part in split_top(inner, Some(b',')) {
                let cand = func_args(part, "to")
                    .or_else(|| func_args(part, "from"))
                    .or_else(|| {
                        func_args(part, "color-stop")
                            .and_then(|cs| split_top(cs, Some(b',')).into_iter().nth(1))
                    })
                    .unwrap_or(part);
                if let Some(c) = split_top(cand, None)
                    .into_iter()
                    .filter_map(|t| eval_color(t, vars, cur, 0))
                    .find(|c| c.alpha() > 0.0)
                {
                    return Some(c);
                }
            }
        }
    }
    split_top(s, None)
        .into_iter()
        .find_map(|t| eval_color(t, vars, cur, 0))
}

fn mix_color(a: Color, b: Color, f: f32) -> Color {
    let inv = 1.0 - f;
    Color::from_rgba(
        (a.red() * inv + b.red() * f).clamp(0.0, 1.0),
        (a.green() * inv + b.green() * f).clamp(0.0, 1.0),
        (a.blue() * inv + b.blue() * f).clamp(0.0, 1.0),
        (a.alpha() * inv + b.alpha() * f).clamp(0.0, 1.0),
    )
    .unwrap_or(a)
}

fn opaque_over(fg: Color, bg: Color) -> Color {
    let a = fg.alpha().clamp(0.0, 1.0);
    if a >= 0.999 {
        return Color::from_rgba(fg.red(), fg.green(), fg.blue(), 1.0).unwrap_or(fg);
    }
    let inv = 1.0 - a;
    Color::from_rgba(
        (fg.red() * a + bg.red() * inv).clamp(0.0, 1.0),
        (fg.green() * a + bg.green() * inv).clamp(0.0, 1.0),
        (fg.blue() * a + bg.blue() * inv).clamp(0.0, 1.0),
        1.0,
    )
    .unwrap_or(bg)
}

fn shade_color(c: Color, factor: f32) -> Color {
    let (r, g, b) = (c.red(), c.green(), c.blue());
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (mut l, delta) = ((max + min) * 0.5, max - min);
    let (h, mut s) = if delta <= f32::EPSILON {
        (0.0, 0.0)
    } else {
        let s = delta / if l <= 0.5 { max + min } else { 2.0 - max - min };
        let mut h = if (max - r).abs() <= f32::EPSILON {
            (g - b) / delta
        } else if (max - g).abs() <= f32::EPSILON {
            2.0 + (b - r) / delta
        } else {
            4.0 + (r - g) / delta
        } * 60.0;
        if h < 0.0 {
            h += 360.0;
        }
        (h, s)
    };
    l = (l * factor).clamp(0.0, 1.0);
    s = (s * factor).clamp(0.0, 1.0);
    if s <= f32::EPSILON {
        return Color::from_rgba(l, l, l, c.alpha()).unwrap_or(c);
    }
    let m2 = if l <= 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let m1 = 2.0 * l - m2;
    let hue = |mut hh: f32| {
        if hh > 360.0 {
            hh -= 360.0;
        } else if hh < 0.0 {
            hh += 360.0;
        }
        if hh < 60.0 {
            m1 + (m2 - m1) * hh / 60.0
        } else if hh < 180.0 {
            m2
        } else if hh < 240.0 {
            m1 + (m2 - m1) * (240.0 - hh) / 60.0
        } else {
            m1
        }
    };
    Color::from_rgba(hue(h + 120.0), hue(h), hue(h - 120.0), c.alpha()).unwrap_or(c)
}

fn parse_sprite(val: &str, base_dir: &Path) -> Option<SpriteSpec> {
    let s = strip_important(val);
    if s.eq_ignore_ascii_case("none") {
        return Some(SpriteSpec::None);
    }
    let png_url = |chunk: &str| -> Option<PathBuf> {
        let raw = find_func_args(chunk, "url")?
            .trim()
            .trim_matches(['"', '\'']);
        if raw.is_empty()
            || raw.contains("://")
            || raw.starts_with("data:")
            || !raw.to_ascii_lowercase().ends_with(".png")
        {
            return None;
        }
        let p = Path::new(raw);
        Some(if p.is_absolute() {
            p.to_path_buf()
        } else {
            base_dir.join(p)
        })
    };
    if let Some(inner) = find_func_args(s, "-gtk-scaled") {
        let args = split_top(inner, Some(b','));
        let (p1, p2) = (
            args.first().and_then(|a| png_url(a)),
            args.get(1).and_then(|a| png_url(a)),
        );
        return (p1.is_some() || p2.is_some()).then_some(SpriteSpec::Paths(p1, p2));
    }
    png_url(s).map(|p| SpriteSpec::Paths(Some(p), None))
}

fn strip_important(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 10 && t.as_bytes()[t.len() - 10..].eq_ignore_ascii_case(b"!important") {
        t[..t.len() - 10].trim_end()
    } else {
        t
    }
}

fn find_matching_paren(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let (mut depth, mut quote, mut i) = (0usize, 0u8, open);
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = b,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn func_args<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let t = s.trim();
    if t.len() > name.len() + 1 && t.as_bytes()[..name.len()].eq_ignore_ascii_case(name.as_bytes())
    {
        if find_matching_paren(t, name.len()) == Some(t.len() - 1) {
            return Some(&t[name.len() + 1..t.len() - 1]);
        }
    }
    None
}

fn find_func_args<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let lower = s.to_ascii_lowercase();
    let needle = format!("{name}(");
    let mut off = 0;
    while let Some(pos) = lower[off..].find(&needle) {
        let idx = off + pos;
        let boundary = idx == 0
            || (!lower.as_bytes()[idx - 1].is_ascii_alphanumeric()
                && lower.as_bytes()[idx - 1] != b'-');
        let open = idx + name.len();
        if boundary {
            return find_matching_paren(s, open).map(|close| &s[open + 1..close]);
        }
        off = open + 1;
    }
    None
}

fn split_top(s: &str, sep: Option<u8>) -> Vec<&str> {
    let (mut out, mut depth, mut quote, mut start, mut i) = (Vec::new(), 0usize, 0u8, None, 0);
    let bytes = s.as_bytes();
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
        } else if depth == 0 && sep.map_or(b.is_ascii_whitespace(), |c| b == c) {
            if let Some(st) = start.take() {
                let part = s[st..i].trim();
                if !part.is_empty() {
                    out.push(part);
                }
            }
            i += 1;
            continue;
        } else {
            if start.is_none() {
                start = Some(i);
            }
            match b {
                b'"' | b'\'' => quote = b,
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        i += 1;
    }
    if let Some(st) = start {
        let part = s[st..].trim();
        if !part.is_empty() {
            out.push(part);
        }
    }
    out
}

fn strip_comments(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let (mut i, mut quote) = (0, 0u8);
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' && i + 1 < bytes.len() {
                out.push('\\');
                let ch = css[i + 1..].chars().next().unwrap();
                out.push(ch);
                i += 1 + ch.len_utf8();
                continue;
            }
            if b == quote {
                quote = 0;
            }
            let ch = css[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
        } else {
            if b == b'"' || b == b'\'' {
                quote = b;
            }
            let ch = css[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn scan_until(bytes: &[u8], mut i: usize, stops: &[u8]) -> usize {
    let (mut quote, mut parens) = (0u8, 0usize);
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = b,
                b'(' => parens += 1,
                b')' => parens = parens.saturating_sub(1),
                _ if parens == 0 && stops.contains(&b) => return i,
                _ => {}
            }
        }
        i += 1;
    }
    bytes.len()
}

fn skip_block(bytes: &[u8], mut i: usize) -> usize {
    if bytes.get(i) != Some(&b'{') {
        return i;
    }
    let (mut depth, mut quote) = (0usize, 0u8);
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = b,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    bytes.len()
}
