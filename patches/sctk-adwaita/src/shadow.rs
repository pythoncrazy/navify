use crate::{parts::DecorationParts, theme};
use std::collections::BTreeMap;
use tiny_skia::{Pixmap, PixmapMut, Point, PremultipliedColorU8};

// These values were generated from a screenshot of an libadwaita window using a script.
// For more details see: https://github.com/PolyMeilex/sctk-adwaita/pull/43
pub const SHADOW_SIZE: u32 = 43;
const SHADOW_PARAMS_ACTIVE: (f32, f32, f32) = (0.206_505_5, 0.104_617_53, -0.000_542_446_2);
const SHADOW_PARAMS_INACTIVE: (f32, f32, f32) = (0.168_297_29, 0.204_299_8, 0.001_769_798_6);

fn shadow(pixel_dist: f32, scale: u32, active: bool) -> f32 {
    let (a, b, c) = if active { SHADOW_PARAMS_ACTIVE } else { SHADOW_PARAMS_INACTIVE };

    a * (-b * (pixel_dist / scale as f32)).exp() + c
}

#[derive(Debug)]
struct RenderedShadow {
    side: Pixmap,
    edges: Pixmap,
}

impl RenderedShadow {
    fn new(scale: u32, active: bool) -> RenderedShadow {
        let shadow_size = SHADOW_SIZE * scale;
        let corner_radius = theme::CORNER_RADIUS * scale;

        #[allow(clippy::unwrap_used)]
        let mut side = Pixmap::new(shadow_size, 1).unwrap();
        for x in 0..side.width() as usize {
            let alpha = (shadow(x as f32 + 0.5, scale, active) * u8::MAX as f32).round() as u8;

            #[allow(clippy::unwrap_used)]
            let color = PremultipliedColorU8::from_rgba(0, 0, 0, alpha).unwrap();
            side.pixels_mut()[x] = color;
        }

        let edges_size = (corner_radius + shadow_size) * 2;
        #[allow(clippy::unwrap_used)]
        let mut edges = Pixmap::new(edges_size, edges_size).unwrap();
        let edges_middle = Point::from_xy(edges_size as f32 / 2.0, edges_size as f32 / 2.0);
        for y in 0..edges_size as usize {
            let y_pos = y as f32 + 0.5;
            for x in 0..edges_size as usize {
                let dist = edges_middle.distance(Point::from_xy(x as f32 + 0.5, y_pos)) - corner_radius as f32;
                let alpha = (shadow(dist, scale, active) * u8::MAX as f32).round() as u8;

                #[allow(clippy::unwrap_used)]
                let color = PremultipliedColorU8::from_rgba(0, 0, 0, alpha).unwrap();
                edges.pixels_mut()[y * edges_size as usize + x] = color;
            }
        }

        RenderedShadow { side, edges }
    }

    fn draw(&self, dst: &mut PixmapMut, scale: u32, part: usize) {
        use DecorationParts as P;
        let (w, h) = (dst.width() as usize, dst.height() as usize);
        let s = (SHADOW_SIZE * scale) as usize;
        let b = (theme::VISIBLE_BORDER_SIZE * scale) as usize;
        let r = (theme::CORNER_RADIUS * scale) as usize;
        let mid = s + r;
        let stride = self.edges.width() as usize;
        let edges = self.edges.pixels();
        let side = self.side.pixels();
        let pixels = dst.pixels_mut();
        let mut corner = |(x, y): (usize, usize), (sx, sy): (usize, usize), width: usize, height: usize| {
            let n = width.min(w.saturating_sub(x)).min(stride - sx);
            if n == 0 {
                return;
            }
            for i in 0..height.min(h.saturating_sub(y)).min(stride - sy) {
                let to = (y + i) * w + x;
                let from = (sy + i) * stride + sx;
                pixels[to..to + n].copy_from_slice(&edges[from..from + n]);
            }
        };
        match part {
            P::TOP | P::BOTTOM => {
                let top = part == P::TOP;
                let (y, sy) = if top { (b, 0) } else { (0, mid + r - b) };
                let right = mid.max(w.saturating_sub(mid));
                corner((0, y), (0, sy), mid, h);
                corner((right, y), (mid, sy), mid, h);
                if right > mid {
                    for (i, row) in pixels.chunks_exact_mut(w).skip(b).take(s).enumerate() {
                        row[mid..right].fill(side[if top { s - 1 - i } else { i }]);
                    }
                }
            }
            P::LEFT | P::RIGHT => {
                let left = part == P::LEFT;
                let (x, sx) = if left { (0, 0) } else { (b, mid + r) };
                let bottom = r.max(h.saturating_sub(r - b));
                corner((x, 0), (sx, s), s, r);
                corner((x, bottom), (sx, mid), s, r - b);
                for row in pixels.chunks_exact_mut(w).take(bottom).skip(r) {
                    if left {
                        for (dst, src) in row.iter_mut().zip(side.iter().rev()) {
                            *dst = *src;
                        }
                    } else {
                        row[b..b + s].copy_from_slice(side);
                    }
                }
            }
            P::HEADER => {
                corner((0, 0), (s, s), r, r);
                corner((w.saturating_sub(r), 0), (mid, s), r, r);
            }
            _ => unreachable!(),
        }
    }
}

/// The shadow pixels of one decoration part.
#[derive(Debug)]
struct PartShadow {
    scale: u32,
    active: bool,
    pixels: Pixmap,
}

#[derive(Default, Debug)]
pub struct Shadow {
    parts: [Option<PartShadow>; 5],
    rendered: BTreeMap<(u32, bool), RenderedShadow>,
}

impl Shadow {
    pub fn draw(&mut self, dst: &mut PixmapMut, scale: u32, active: bool, part: usize) {
        let (w, h) = (dst.width(), dst.height());
        let fits = |cached: &PartShadow| {
            let size = (cached.pixels.width(), cached.pixels.height());
            (cached.scale, cached.active, size) == (scale, active, (w, h))
        };
        let cached = match self.parts[part].take().filter(fits) {
            Some(cached) => cached,
            None => {
                let shadow = self.rendered.entry((scale, active)).or_insert_with(|| RenderedShadow::new(scale, active));
                let mut pixels = Pixmap::new(w, h).expect("valid destination size");
                shadow.draw(&mut pixels.as_mut(), scale, part);
                PartShadow { scale, active, pixels }
            }
        };
        dst.data_mut().copy_from_slice(cached.pixels.data());
        self.parts[part] = Some(cached);
    }
}
