use iced::Color;
use image::{RgbImage, imageops, imageops::FilterType};

const GRAY: Color = iced::color!(0x535353);
const SIDE: u32 = 300;
const SWATCHES: usize = 16;
const SATURATIONS: [[f32; 3]; 2] = [[0.35, 1.0, 1.0], [0.0, 0.3, 0.4]];
const LIGHTS: [[f32; 3]; 3] = [[0.55, 0.74, 1.0], [0.3, 0.5, 0.7], [0.0, 0.26, 0.45]];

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

fn chroma(c: [u8; 3]) -> u8 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn usable(color: [u8; 3]) -> bool {
    let (hue, saturation, light) = hsl(color);
    let skin = (10.0..=37.0).contains(&hue) && saturation <= 0.82;
    color.iter().any(|&c| c > 6) && light < 0.95 && !skin
}

type Bins<'a> = &'a mut [([u8; 3], u32)];

fn group(colors: Bins<'_>) -> (u32, u64, usize, Bins<'_>) {
    let span = [0, 1, 2].map(|i| {
        let v = colors.iter().map(|c| c.0[i]);
        v.clone().max().unwrap_or(0) - v.min().unwrap_or(0)
    });
    let count = colors.iter().map(|c| c.1).sum();
    let size = span.iter().map(|&s| u64::from(s) + 1).product();
    let axis = (0..3).rev().max_by_key(|&i| span[i]).expect("an axis");
    (count, size, axis, colors)
}

pub(super) fn accent(img: &RgbImage) -> Color {
    let resized;
    let pixels = match img.width().max(img.height()) > SIDE {
        true => {
            let (w, h) = super::decode::fit_size(img.width(), img.height(), SIDE);
            resized = imageops::resize(img, w, h, FilterType::Lanczos3);
            &resized
        }
        false => img,
    };
    let area = (pixels.width() * pixels.height()) as f32;
    let mut counts = vec![0u32; 1 << 15];
    for pixel in pixels.pixels() {
        let [r, g, b] = pixel.0.map(|c| usize::from(c >> 3));
        counts[r << 10 | g << 5 | b] += 1;
    }
    let colors = counts.into_iter().enumerate().filter(|c| c.1 > 0);
    let colors = colors.map(|(i, count)| ([i >> 10, i >> 5, i].map(|c| c as u8 & 31), count));
    let mut colors: Vec<_> = colors.filter(|c| usable(c.0)).collect();
    let (mut vivid, mut total) = (0u32, 0u32);
    for &(c, n) in &colors {
        total += n;
        let hi = u32::from(chroma(c)) * 20 > u32::from(c[0].max(c[1]).max(c[2])) * 3;
        vivid += u32::from(hi) * n;
    }
    if vivid as f32 <= 0.022 * total as f32 {
        return GRAY;
    }
    let mut groups = vec![group(&mut colors)];
    while groups.len() < SWATCHES {
        let largest = (0..groups.len()).rev().max_by_key(|&i| groups[i].1);
        let largest = largest.expect("a group");
        if groups[largest].3.len() < 2 {
            break;
        }
        let (count, _, axis, c) = groups.swap_remove(largest);
        let order = [[0, 1, 2], [1, 0, 2], [2, 1, 0]][axis];
        c.sort_unstable_by_key(|c| order.iter().fold(0, |k, &i| k << 5 | u16::from(c.0[i])));
        let mut seen = 0;
        let median = c.iter().position(|c| {
            seen += c.1;
            seen >= count / 2
        });
        let (low, high) = c.split_at_mut((median.expect("a median") + 1).min(c.len() - 1));
        groups.extend([group(low), group(high)]);
    }
    let swatches = groups.into_iter().map(|(count, _, _, c)| {
        let color = [0, 1, 2].map(|i| {
            let total: u32 = c.iter().map(|x| u32::from(x.0[i]) * x.1).sum();
            ((total + count / 2) / count) as u8
        });
        (color, count as f32)
    });
    let mut swatches: Vec<_> = swatches.filter(|s| usable(s.0)).collect();
    let most = swatches.iter().map(|s| s.1).fold(1.0, f32::max);
    let mut picks = Vec::new();
    for sat in &SATURATIONS {
        for light in &LIGHTS {
            let fit = |color| {
                let (_, s, l) = hsl(color);
                let ok = (sat[0]..=sat[2]).contains(&s) && (light[0]..=light[2]).contains(&l);
                ok.then(|| -0.24 * (s - sat[1]).abs() - 0.52 * (l - light[1]).abs())
            };
            let fits = swatches.iter().enumerate();
            let fits = fits.filter_map(|(i, s)| Some((i, fit(s.0)? + 0.24 * s.1 / most)));
            if let Some((best, _)) = fits.rev().max_by(|a, b| a.1.total_cmp(&b.1)) {
                let (color, count) = swatches.remove(best);
                picks.push((color, hsl(color).0, count / area));
            }
        }
    }
    let score = |&(color, hue, share): &([u8; 3], f32, f32)| {
        let near = |&&(_, other, _): &&(_, f32, _)| {
            let d = (other - hue).abs();
            d.min(360.0 - d) <= 60.0
        };
        let family: f32 = picks.iter().filter(near).map(|p| p.2).sum();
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
