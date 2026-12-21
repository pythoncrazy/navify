use iced::Color;
use image::{DynamicImage, imageops::FilterType};

const GRAY: Color = iced::color!(0x535353);
const SIDE: u32 = 300;
const SWATCHES: usize = 16;
const SATURATIONS: [[f32; 3]; 2] = [[0.35, 1.0, 1.0], [0.0, 0.3, 0.4]];
const LIGHTS: [[f32; 3]; 3] = [[0.55, 0.74, 1.0], [0.3, 0.5, 0.7], [0.0, 0.26, 0.45]];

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
        Self {
            count: colors.iter().map(|c| c.1).sum(),
            size: span.iter().map(|&s| u64::from(s) + 1).product(),
            axis: (0..3).rev().max_by_key(|&i| span[i]).expect("an axis"),
            colors,
        }
    }

    fn split(self) -> [Self; 2] {
        let order = [[0, 1, 2], [1, 0, 2], [2, 1, 0]][self.axis];
        self.colors
            .sort_unstable_by_key(|c| order.iter().fold(0, |key, &i| key << 5 | u16::from(c.0[i])));
        let mut seen = 0;
        let median = self.colors.iter().position(|c| {
            seen += c.1;
            seen >= self.count / 2
        });
        let end = (median.expect("a median") + 1).min(self.colors.len() - 1);
        let (low, high) = self.colors.split_at_mut(end);
        [Self::new(low), Self::new(high)]
    }
}

fn hsl(color: [u8; 3]) -> (f32, f32, f32) {
    let [r, g, b] = color.map(|c| f32::from(c << 3) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (range, light) = (max - min, (max + min) / 2.0);
    let hue = match () {
        _ if range == 0.0 => 0.0,
        _ if max == r => ((g - b) / range).rem_euclid(6.0),
        _ if max == g => (b - r) / range + 2.0,
        _ => (r - g) / range + 4.0,
    };
    let saturation = (range / (1.0 - (2.0 * light - 1.0).abs())).min(1.0);
    (hue * 60.0, saturation, light)
}

fn chroma(color: [u8; 3]) -> u8 {
    color.iter().max().expect("a color") - color.iter().min().expect("a color")
}

fn usable(color: [u8; 3]) -> bool {
    let (hue, saturation, light) = hsl(color);
    let skin = (10.0..=37.0).contains(&hue) && saturation <= 0.82;
    color.iter().any(|&c| c > 6) && light < 0.95 && !skin
}

fn swatches(colors: &mut [([u8; 3], u32)]) -> Vec<([u8; 3], f32)> {
    let mut groups = vec![Group::new(colors)];
    while groups.len() < SWATCHES {
        let largest = (0..groups.len()).rev().max_by_key(|&i| groups[i].size);
        let largest = largest.expect("a group");
        if groups[largest].colors.len() < 2 {
            break;
        }
        let group = groups.swap_remove(largest);
        groups.extend(group.split());
    }
    let swatches = groups.iter().map(|group| {
        let mean = [0, 1, 2].map(|i| {
            let total: u32 = group.colors.iter().map(|c| u32::from(c.0[i]) * c.1).sum();
            ((total + group.count / 2) / group.count) as u8
        });
        (mean, group.count as f32)
    });
    swatches.filter(|swatch| usable(swatch.0)).collect()
}

fn picks(mut swatches: Vec<([u8; 3], f32)>, area: f32) -> Vec<([u8; 3], f32, f32)> {
    let most = swatches.iter().map(|swatch| swatch.1).fold(1.0, f32::max);
    let mut picks = Vec::new();
    for saturations in &SATURATIONS {
        for lights in &LIGHTS {
            let fit = |color| {
                let (_, s, l) = hsl(color);
                let inside = |v, range: &[f32; 3]| (range[0]..=range[2]).contains(v);
                (inside(&s, saturations) && inside(&l, lights))
                    .then(|| -0.24 * (s - saturations[1]).abs() - 0.52 * (l - lights[1]).abs())
            };
            let fits = swatches.iter().enumerate();
            let fits = fits.filter_map(|(i, s)| Some((i, fit(s.0)? + 0.24 * s.1 / most)));
            let best = fits.rev().max_by(|a, b| a.1.total_cmp(&b.1));
            let Some((best, _)) = best else { continue };
            let (color, count) = swatches.remove(best);
            picks.push((color, hsl(color).0, count / area));
        }
    }
    picks
}

pub(super) fn accent(img: &DynamicImage) -> Color {
    let pixels = match img.width().max(img.height()) > SIDE {
        true => img.resize(SIDE, SIDE, FilterType::Lanczos3).into_rgb8(),
        false => img.to_rgb8(),
    };
    let area = (pixels.width() * pixels.height()) as f32;
    let mut counts = vec![0; 1 << 15];
    for pixel in pixels.pixels() {
        let [r, g, b] = pixel.0.map(|c| usize::from(c >> 3));
        counts[r << 10 | g << 5 | b] += 1;
    }
    let colors = counts.into_iter().enumerate().filter(|c| c.1 > 0);
    let colors = colors.map(|(i, count)| ([i >> 10, i >> 5, i].map(|c| c as u8 & 31), count));
    let mut colors: Vec<_> = colors.filter(|c| usable(c.0)).collect();
    let vivid = colors.iter().filter(|(color, _)| {
        let max = color.iter().max().expect("a color");
        u32::from(chroma(*color)) * 20 > u32::from(*max) * 3
    });
    let vivid: u32 = vivid.map(|c| c.1).sum();
    if vivid as f32 <= 0.022 * colors.iter().map(|c| c.1).sum::<u32>() as f32 {
        return GRAY;
    }
    let picks = picks(swatches(&mut colors), area);
    let score = |&(color, hue, share): &([u8; 3], f32, f32)| {
        let near = picks.iter().filter(|&&(_, other, _)| {
            let distance = (other - hue).abs();
            distance.min(360.0 - distance) <= 60.0
        });
        let family: f32 = near.map(|&(_, _, share)| share).sum();
        let yellow = chroma(color) > 0 && (36.0..=80.0).contains(&hue);
        f32::from(chroma(color) << 3) / 255.0 + share
            - f32::from(yellow) * 0.8
            - f32::from(family < 0.0225) * 5.0
            - f32::from(share < 0.0017) * 9.0
    };
    let scores = picks.iter().rev().map(|pick| (score(pick), pick.0));
    let best = scores.max_by(|a, b| a.0.total_cmp(&b.0));
    let Some((_, color)) = best else { return GRAY };
    let [r, g, b] = color.map(|c| c << 3);
    Color::from_rgb8(r, g, b)
}
