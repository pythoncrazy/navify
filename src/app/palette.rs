use iced::Color;
use image::DynamicImage;

const SWATCHES: usize = 20;

struct Group<'a> {
    count: u32,
    size: u64,
    axis: usize,
    colors: &'a mut [([u8; 3], u32)],
}

impl<'a> Group<'a> {
    fn new(colors: &'a mut [([u8; 3], u32)]) -> Self {
        let span = [0, 1, 2].map(|i| {
            let values = colors.iter().map(|c| c.0[i]);
            values.clone().max().unwrap_or(0) - values.min().unwrap_or(0)
        });
        let count = colors.iter().map(|c| c.1).sum::<u32>();
        Self {
            count,
            size: span.iter().map(|&s| u64::from(s) + 1).product::<u64>() * u64::from(count),
            axis: (0..3).max_by_key(|&i| span[i]).expect("three channels"),
            colors,
        }
    }

    fn split(self) -> [Self; 2] {
        let half = self.count.div_ceil(2);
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

pub(super) fn accent(img: &DynamicImage) -> Color {
    let pixels = img.to_rgb8();
    let area = (pixels.width() * pixels.height()) as f32;
    let mut counts = vec![0; 1 << 15];
    for pixel in pixels.pixels() {
        let [r, g, b] = pixel.0.map(|c| usize::from(c >> 3));
        counts[r << 10 | g << 5 | b] += 1;
    }
    let colors = counts.into_iter().enumerate().filter(|c| c.1 > 0);
    let mut colors: Vec<_> = colors
        .map(|(i, count)| ([i >> 10, i >> 5, i].map(|c| c as u8 & 31), count))
        .filter(|c| usable(rgb(c.0)))
        .collect();

    let mut groups = vec![Group::new(&mut colors)];
    while groups.len() < SWATCHES {
        let largest = (0..groups.len()).max_by_key(|&i| groups[i].size);
        let group = groups.swap_remove(largest.expect("a group"));
        if group.colors.len() < 2 {
            groups.push(group);
            break;
        }
        groups.extend(group.split());
    }
    let swatches = groups.iter().filter(|group| !group.colors.is_empty());
    let swatches = swatches.map(|group| {
        let count = group.count;
        let mean = [0, 1, 2].map(|i| {
            let total: u32 = group.colors.iter().map(|c| u32::from(c.0[i]) * c.1).sum();
            ((total + count / 2) / count) as u8
        });
        (rgb(mean), count as f32)
    });
    let swatches: Vec<_> = swatches.filter(|swatch| usable(swatch.0)).collect();
    let score = |&(color, count): &([f32; 3], f32)| {
        let (hue, saturation, light) = hsl(color);
        let share = count / area;
        if !(0.2..=0.8).contains(&light) {
            return share - 10.0;
        }
        0.2 * (share / 0.2).min(1.0)
            - 0.2 * (saturation - 0.9).abs()
            - 0.35 * (light - 0.5).abs()
            - f32::from((25.0..=65.0).contains(&hue)) * 0.15
    };
    let best = swatches.iter().max_by(|a, b| score(a).total_cmp(&score(b)));
    best.map_or(Color::from_rgb8(83, 83, 83), |swatch| swatch.0.into())
}
