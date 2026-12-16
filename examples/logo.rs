use image::{ExtendedColorType::Rgba8, ImageEncoder, codecs::png::PngEncoder};
use tiny_skia::{Color, FillRule, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

const ARROW: [(f32, f32); 4] = [(3.0, 11.0), (22.0, 2.0), (13.0, 21.0), (11.0, 13.0)];
const JOIN: f32 = 0.05;
const ICO_SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

fn arrow(size: f32) -> [(f32, f32); 4] {
    let scale = 0.54 / 19.0 * size;
    ARROW.map(|(x, y)| {
        let x = size / 2.0 + (x - 13.1) * scale;
        (x, size / 2.0 + (y - 10.9) * scale)
    })
}

fn png(size: u32) -> Vec<u8> {
    let (width, identity) = (size as f32, Transform::identity());
    let mut pixmap = Pixmap::new(size, size).expect("the size is not zero");
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(Color::from_rgba8(0x1e, 0xd7, 0x60, 0xff));
    let center = width / 2.0;
    let circle = PathBuilder::from_circle(center, center, center).expect("a circle");
    pixmap.fill_path(&circle, &paint, FillRule::Winding, identity, None);
    let [start, rest @ ..] = arrow(width);
    let mut builder = PathBuilder::new();
    builder.move_to(start.0, start.1);
    for (x, y) in rest {
        builder.line_to(x, y);
    }
    builder.close();
    let path = builder.finish().expect("the arrow has points");
    paint.set_color(Color::BLACK);
    pixmap.fill_path(&path, &paint, FillRule::Winding, identity, None);
    let stroke = Stroke {
        width: JOIN * width,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, identity, None);
    let colors = pixmap.pixels().iter().map(|pixel| pixel.demultiply());
    let rgba: Vec<u8> = colors
        .flat_map(|c| [c.red(), c.green(), c.blue(), c.alpha()])
        .collect();
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&rgba, size, size, Rgba8)
        .expect("the PNG encodes");
    png
}

fn main() -> std::io::Result<()> {
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let points = arrow(1024.0).map(|(x, y)| format!("{x:.1} {y:.1}"));
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1024 1024\">\
         <circle cx=\"512\" cy=\"512\" r=\"512\" fill=\"#1ed760\"/><path d=\"M{}Z\" \
         fill=\"#000\" stroke=\"#000\" stroke-width=\"{:.1}\" stroke-linejoin=\"round\"/></svg>\n",
        points.join("L"),
        JOIN * 1024.0
    );
    std::fs::write(assets.join("navify.svg"), svg)?;
    let count = ICO_SIZES.len();
    let mut head = [0, 1, count as u16].map(u16::to_le_bytes).concat();
    let mut body = Vec::new();
    for size in [16, 24, 32, 48, 64, 128, 256, 512] {
        let png = png(size);
        let dir = assets.join(format!("icons/hicolor/{size}x{size}/apps"));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("navify.png"), &png)?;
        if ICO_SIZES.contains(&size) {
            let side = (size % 256) as u8;
            let offset = 6 + 16 * count + body.len();
            head.extend([side, side, 0, 0, 1, 0, 32, 0]);
            let place = [png.len(), offset].map(|n| (n as u32).to_le_bytes());
            head.extend(place.concat());
            body.extend(png);
        }
    }
    std::fs::write(assets.join("navify.ico"), [head, body].concat())
}
