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
            |image| vec![image.bounds().expand(1.0)],
            Image::eq,
        );

        [quads, text, images].concat()
    }

    pub fn changes(previous: &[Self], current: &[Self]) -> Vec<Rectangle> {
        let pairs = previous.iter().zip(current);
        let head = pairs.take_while(|(old, new)| old.bounds == new.bounds).count();
        let tail = previous.len().min(current.len()) - head;
        let [(old, old_end), (new, new_end)] =
            [previous, current].map(|layers| layers.split_at(layers.len() - tail));
        let pairs = old.iter().zip(new).take(head).chain(old_end.iter().zip(new_end));
        let alone = old[head..].iter().chain(&new[head..]);
        let damage = pairs.flat_map(|(old, new)| Self::damage(old, new));
        damage.chain(alone.map(|layer| layer.bounds)).collect()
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
