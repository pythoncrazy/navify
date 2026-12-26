use crate::core::renderer::Quad;
use crate::core::{Background, Rectangle};
use crate::graphics::text::Text;
use crate::graphics::{self, Image, damage, layer};

pub type Stack = layer::Stack<Layer>;

#[derive(Debug, Clone)]
pub struct Layer {
    pub bounds: Rectangle,
    pub quads: Vec<(Quad, Background)>,
    pub images: Vec<Image>,
    pub text: Vec<Text>,
}

impl Layer {
    pub fn damage(old: &Self, new: &Self) -> Vec<Rectangle> {
        if old.bounds != new.bounds {
            return vec![old.bounds, new.bounds];
        }
        let clip = |b: Rectangle| {
            b.expand(1.0)
                .intersection(&new.bounds)
                .into_iter()
                .collect()
        };
        [
            damage::list(
                &old.quads,
                &new.quads,
                |(q, _)| clip(q.bounds),
                PartialEq::eq,
            ),
            damage::list(
                &old.text,
                &new.text,
                |t| crate::text::ink(t).into_iter().collect(),
                Text::eq,
            ),
            damage::list(&old.images, &new.images, |i| clip(i.bounds()), Image::eq),
        ]
        .concat()
    }

    pub fn changes(old: &[Self], new: &[Self]) -> Vec<(Rectangle, usize)> {
        let head = old
            .iter()
            .zip(new)
            .take_while(|(a, b)| a.bounds == b.bounds)
            .count();
        let tail = old.len().min(new.len()) - head;
        let [(o, o_end), (n, n_end)] = [old, new].map(|ls| ls.split_at(ls.len() - tail));
        let ends = o_end.iter().zip(n_end).zip(n.len() + 1..);
        let dmg = o
            .iter()
            .zip(n)
            .take(head)
            .zip(1..)
            .chain(ends)
            .flat_map(|((a, b), above)| {
                Self::damage(a, b)
                    .into_iter()
                    .map(move |area| (area, above))
            });
        let gone = o[head..].iter().map(|l| (l.bounds, new.len()));
        let added = n[head..]
            .iter()
            .zip(head + 1..)
            .map(|(l, above)| (l.bounds, above));
        dmg.chain(gone).chain(added).collect()
    }

    pub fn hidden(mut area: Rectangle, above: &[Self], scale: f32) -> Option<Rectangle> {
        let cut = |from: f32, to: f32, s: f32, e: f32| match () {
            _ if s <= from && e > from => (e.min(to), to),
            _ if s < to && e >= to => (from, s.max(from)),
            _ => (from, to),
        };
        for layer in above {
            let bounds = crate::engine::round(layer.bounds * scale);
            for (q, bg) in &layer.quads {
                let opaque = matches!(bg, Background::Color(c) if c.a == 1.0);
                let flat = q.border.width == 0.0 && q.border.radius == 0.0.into();
                let Some(c) = (opaque && flat)
                    .then(|| crate::engine::edges(q.bounds * scale, f32::ceil, f32::floor))
                    .and_then(|r| r.intersection(&bounds))
                else {
                    continue;
                };
                let (x, r, y, b) = (area.x, area.x + area.width, area.y, area.y + area.height);
                let (ny, nb) = if c.x <= x && c.x + c.width >= r {
                    cut(y, b, c.y, c.y + c.height)
                } else {
                    (y, b)
                };
                let (nx, nr) = if c.y <= y && c.y + c.height >= b {
                    cut(x, r, c.x, c.x + c.width)
                } else {
                    (x, r)
                };
                if nr <= nx || nb <= ny {
                    return None;
                }
                area = Rectangle::new((nx, ny).into(), (nr - nx, nb - ny).into());
            }
        }
        Some(area)
    }

    fn order(&self) -> impl DoubleEndedIterator<Item = usize> {
        [
            (!self.quads.is_empty(), 1),
            (!self.images.is_empty(), 3),
            (!self.text.is_empty(), 4),
        ]
        .into_iter()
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
