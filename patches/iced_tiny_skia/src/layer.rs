use crate::core::renderer::Quad;
use crate::core::{Background, Rectangle};
use crate::graphics::damage;
use crate::graphics::layer;
use crate::graphics::text::Text;
use crate::graphics::{self, Image};

pub type Stack = layer::Stack<Layer>;

#[derive(Debug, Clone)]
pub struct Layer {
    pub bounds: Rectangle,
    pub quads: Vec<(Quad, Background)>,
    pub images: Vec<Image>,
    pub text: Vec<Text>,
}

impl Layer {
    pub fn damage(previous: &Self, current: &Self) -> Vec<Rectangle> {
        if previous.bounds != current.bounds {
            return vec![previous.bounds, current.bounds];
        }

        let quads = damage::list(
            &previous.quads,
            &current.quads,
            |(quad, _)| {
                quad.bounds
                    .expand(1.0)
                    .intersection(&current.bounds)
                    .into_iter()
                    .collect()
            },
            PartialEq::eq,
        );

        let text = damage::list(
            &previous.text,
            &current.text,
            |text| crate::text::ink(text).into_iter().collect(),
            Text::eq,
        );

        let images = damage::list(
            &previous.images,
            &current.images,
            |image| {
                image
                    .bounds()
                    .expand(1.0)
                    .intersection(&current.bounds)
                    .into_iter()
                    .collect()
            },
            Image::eq,
        );

        [quads, text, images].concat()
    }

    // Each damage area has the index of the first new layer that is drawn
    // over it.
    pub fn changes(previous: &[Self], current: &[Self]) -> Vec<(Rectangle, usize)> {
        let pairs = previous.iter().zip(current);
        let head = pairs.take_while(|(old, new)| old.bounds == new.bounds).count();
        let tail = previous.len().min(current.len()) - head;
        let [(old, old_end), (new, new_end)] =
            [previous, current].map(|layers| layers.split_at(layers.len() - tail));
        let ends = old_end.iter().zip(new_end).zip(new.len() + 1..);
        let pairs = old.iter().zip(new).take(head).zip(1..).chain(ends);
        let damage = pairs.flat_map(|((old, new), above)| {
            Self::damage(old, new).into_iter().map(move |area| (area, above))
        });
        let gone = old[head..].iter().map(|layer| (layer.bounds, current.len()));
        let added = new[head..].iter().zip(head + 1..);
        let added = added.map(|(layer, above)| (layer.bounds, above));
        damage.chain(gone).chain(added).collect()
    }

    // An opaque flat quad of a layer above hides the pixels under it, and
    // these pixels did not change when the quad and the layers above it did
    // not change. The area is cut where such a quad goes across it.
    pub fn hidden(mut area: Rectangle, above: &[Self], scale: f32) -> Option<Rectangle> {
        for layer in above {
            let bounds = crate::engine::round(layer.bounds * scale);
            let covers = layer.quads.iter().filter_map(|(quad, background)| {
                let opaque = matches!(background, Background::Color(color) if color.a == 1.0);
                let flat = quad.border.width == 0.0 && quad.border.radius == 0.0.into();
                let full = quad.bounds * scale;
                let [x, y] = [full.x, full.y].map(f32::ceil);
                let [right, bottom] = [full.x + full.width, full.y + full.height].map(f32::floor);
                let whole = Rectangle::new((x, y).into(), (right - x, bottom - y).into());
                (opaque && flat).then_some(whole)?.intersection(&bounds)
            });
            for cover in covers {
                let [(x, right), (y, bottom)] = [(area.x, area.x + area.width), (area.y, area.y + area.height)];
                let wide = cover.x <= x && cover.x + cover.width >= right;
                let tall = cover.y <= y && cover.y + cover.height >= bottom;
                let cut = |from: f32, to: f32, start: f32, end: f32| match () {
                    _ if start <= from && end > from => (end.min(to), to),
                    _ if start < to && end >= to => (from, start.max(from)),
                    _ => (from, to),
                };
                let (y, bottom) = if wide { cut(y, bottom, cover.y, cover.y + cover.height) } else { (y, bottom) };
                let (x, right) = if tall { cut(x, right, cover.x, cover.x + cover.width) } else { (x, right) };
                area = Rectangle::new((x, y).into(), (right - x, bottom - y).into());
                if area.width <= 0.0 || area.height <= 0.0 {
                    return None;
                }
            }
        }
        Some(area)
    }

    fn order(&self) -> impl DoubleEndedIterator<Item = usize> {
        [
            !self.quads.is_empty(),
            !self.images.is_empty(),
            !self.text.is_empty(),
        ]
        .into_iter()
        .zip([1, 3, 4])
        .filter_map(|(used, k)| used.then_some(k))
    }
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            bounds: Rectangle::INFINITE,
            quads: Vec::new(),
            text: Vec::new(),
            images: Vec::new(),
        }
    }
}

impl graphics::Layer for Layer {
    fn with_bounds(bounds: Rectangle) -> Self {
        Self {
            bounds,
            ..Self::default()
        }
    }

    fn bounds(&self) -> Rectangle {
        self.bounds
    }

    fn flush(&mut self) {}

    fn resize(&mut self, bounds: Rectangle) {
        self.bounds = bounds;
    }

    fn reset(&mut self) {
        self.bounds = Rectangle::INFINITE;

        self.quads.clear();
        self.text.clear();
        self.images.clear();
    }

    fn start(&self) -> usize {
        self.order().next().unwrap_or(usize::MAX)
    }

    fn end(&self) -> usize {
        self.order().next_back().unwrap_or(0)
    }

    fn merge(&mut self, layer: &mut Self) {
        self.quads.append(&mut layer.quads);
        self.text.append(&mut layer.text);
        self.images.append(&mut layer.images);
    }
}
