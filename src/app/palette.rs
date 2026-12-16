use iced::Color;
use image::{DynamicImage, GenericImageView};

const SIDE: u32 = 64;
const SWATCHES: usize = 16;
const STRONG: [f32; 3] = [0.35, 1.0, 1.0];

struct Group<'a> {
    volume: u32,
    axis: usize,
    colors: &'a mut [([u8; 3], u32)],
}

impl<'a> Group<'a> {
    fn new(colors: &'a mut [([u8; 3], u32)]) -> Self {
        let span = [0, 1, 2].map(|i| {
            let values = colors.iter().map(|c| c.0[i]);
            values.clone().max().unwrap_or(0) - values.min().unwrap_or(0)
        });
        Self {
            volume: span.iter().map(|&s| u32::from(s) + 1).product(),
            axis: (0..3).max_by_key(|&i| span[i]).expect("three channels"),
            colors,
        }
    }

    fn count(&self) -> u32 {
        self.colors.iter().map(|c| c.1).sum()
    }

    fn split(self) -> [Self; 2] {
        let half = self.count().div_ceil(2);
        self.colors.sort_by_key(|c| c.0[self.axis]);
        let mut seen = 0;
        let median = self.colors.iter().position(|c| {
            seen += c.1;
            seen >= half
        });
        let end = (median.expect("a median") + 1).min(self.colors.len() - 1);
        let (low, high) = self.colors.split_at_mut(end);
        [Self::new(low), Self::new(high)]
    }
}

fn rgb(color: [u8; 3]) -> [f32; 3] {
    color.map(|c| f32::from(c << 3) / 255.0)
}

fn hsl([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (range, light) = (max - min, (max + min) / 2.0);
    let hue = match () {
        _ if range == 0.0 => 0.0,
        _ if max == r => ((g - b) / range).rem_euclid(6.0),
        _ if max == g => (b - r) / range + 2.0,
        _ => (r - g) / range + 4.0,
    };
    let saturation = range / (1.0 - (2.0 * light - 1.0).abs()).max(1e-6);
    (hue * 60.0, saturation, light)
}

fn usable(color: [f32; 3]) -> bool {
    let (hue, saturation, light) = hsl(color);
    light > 0.05 && light < 0.95 && !((10.0..=37.0).contains(&hue) && saturation <= 0.82)
}

fn yellow(color: [f32; 3]) -> bool {
    (37.0..70.0).contains(&hsl(color).0)
}

pub(super) fn accent(img: &DynamicImage) -> Color {
    let mut samples = Vec::with_capacity((SIDE * SIDE) as usize);
    if img.width() > 0 && img.height() > 0 {
        let middle = |i: u32, length: u32| (2 * i + 1) * length / (2 * SIDE);
        for y in (0..SIDE).map(|y| middle(y, img.height())) {
            for x in (0..SIDE).map(|x| middle(x, img.width())) {
                let [r, g, b, _] = img.get_pixel(x, y).0;
                samples.push([r >> 3, g >> 3, b >> 3]);
            }
        }
    }
    samples.sort_unstable();
    let mut colors: Vec<_> = samples
        .chunk_by(|a, b| a == b)
        .map(|same| (same[0], same.len() as u32))
        .filter(|c| usable(rgb(c.0)))
        .collect();

    let mut groups = vec![Group::new(&mut colors)];
    while groups.len() < SWATCHES {
        let largest = (0..groups.len()).max_by_key(|&i| groups[i].volume);
        let group = groups.swap_remove(largest.expect("a group"));
        if group.colors.len() < 2 {
            groups.push(group);
            break;
        }
        groups.extend(group.split());
    }
    let swatches: Vec<([f32; 3], f32)> = groups
        .iter()
        .filter(|group| !group.colors.is_empty())
        .map(|group| {
            let count = group.count();
            let mean = [0, 1, 2].map(|i| {
                let total: u32 = group.colors.iter().map(|c| u32::from(c.0[i]) * c.1).sum();
                ((total + count / 2) / count) as u8
            });
            (rgb(mean), count as f32)
        })
        .filter(|swatch| usable(swatch.0))
        .collect();

    let colorful = swatches.iter().filter(|swatch| {
        let (_, saturation, light) = hsl(swatch.0);
        light < 0.8 || saturation >= 0.25
    });
    let top = colorful.map(|swatch| swatch.1).fold(0.0, f32::max);
    let pick = |allowed: fn([f32; 3]) -> bool, light: [f32; 3], saturation: [f32; 3]| {
        swatches
            .iter()
            .filter(|&&(color, count)| count >= top * 0.1 && allowed(color))
            .filter_map(|&(color, count)| {
                let (_, s, l) = hsl(color);
                let fits = (saturation[0]..=saturation[2]).contains(&s)
                    && (light[0]..=light[2]).contains(&l);
                let score = (1.0 - (s - saturation[1]).abs()) * 0.24
                    + (1.0 - (l - light[1]).abs()) * 0.52
                    + (count / top).min(1.0) * 0.24;
                fits.then_some((score, color))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|best| best.1)
    };
    let dark = |c| Color::from(c).relative_luminance() <= 0.31;
    pick(dark, [0.3, 0.5, 0.7], STRONG)
        .or_else(|| pick(dark, [0.0, 0.26, 0.45], STRONG))
        .or_else(|| pick(|c| !yellow(c), [0.3, 0.74, 1.0], STRONG))
        .or_else(|| pick(yellow, [0.3, 0.74, 1.0], STRONG))
        .or_else(|| pick(|_| true, [0.15, 0.26, 0.45], [0.05, 0.3, 0.4]))
        .map_or(Color::from_rgb8(83, 83, 83), Color::from)
}
