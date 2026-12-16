use iced_test::renderer::graphics::text::{cosmic_text::fontdb::FaceInfo, font_system};

#[test]
fn icon_fonts_have_every_icon() {
    let mut fonts = font_system().write().expect("font system");
    let theme = include_str!("../src/theme.rs");
    let lucide = include_bytes!("../assets/fonts/lucide.ttf").as_slice();
    let fill = include_bytes!("../assets/fonts/phosphor-fill.ttf").as_slice();
    for (module, family, bytes) in [("icon", "lucide", lucide), ("fill", "Phosphor-Fill", fill)] {
        fonts.load_font(bytes.into());
        let raw = fonts.raw();
        let has_family = |face: &&FaceInfo| face.families.iter().any(|(name, _)| name == family);
        let face = raw.db().faces().find(has_family).expect("icon face");
        let (id, weight) = (face.id, face.weight);
        let font = raw.get_font(id, weight).expect("icon font");
        let glyphs = font.as_swash().charmap();
        let head = format!("pub mod {module} {{");
        let body = theme.split_once(&*head).expect("icon module").1;
        let body = body.split_once("\n}").expect("module end").0;
        let codes = body.split("'\\u{").skip(1);
        let codes: Vec<&str> = codes
            .filter_map(|rest| Some(rest.split_once('}')?.0))
            .collect();
        let has_glyph = |code: &&str| {
            let point = u32::from_str_radix(code, 16).expect("hex code point");
            glyphs.map(point) != 0
        };
        assert!(!codes.is_empty(), "{module} has no icons");
        let missing: Vec<_> = codes.into_iter().filter(|code| !has_glyph(code)).collect();
        assert!(missing.is_empty(), "{family} has no glyph for {missing:?}");
    }
}
