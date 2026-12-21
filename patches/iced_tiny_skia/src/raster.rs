use crate::core::image::{Allocation, Error, Handle, Id, allocate};
use crate::core::{Rectangle, Size, Transformation};
use crate::engine::{clipped, into_pixel, into_transform, round, rounded};
use crate::graphics::{self, Image};

use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use tiny_skia::{BlendMode, FilterQuality, IntSize, Pixmap, PixmapMut, PixmapPaint, Transform};

// Entries and copies that were not used in the last `AGE` frames are
// dropped. The copies of an image that is not in the frame are dropped at
// once, because a window at rest draws no next frame. A partial redraw thus
// keeps the covers that are on screen but outside the damage area.
// Full-size pixels are dropped after each frame. A new entry reads only the
// image size, so a layout decodes no pixels for images off the screen.
const AGE: u64 = 30;

#[derive(Debug, Default)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

#[derive(Debug, Default)]
struct Cache {
    entries: FxHashMap<Id, (u64, Option<Entry>)>,
    frame: u64,
}

#[derive(Debug)]
struct Entry {
    size: Size<u32>,
    pixels: Option<Pixmap>,
    scaled: Vec<(u64, Pixmap, bool)>,
    keep: bool,
}

impl Pipeline {
    pub fn dimensions(&self, handle: &Handle) -> Result<Size<u32>, Error> {
        Ok(self.cache.borrow_mut().entry(handle)?.size)
    }

    pub fn load(&self, handle: &Handle) -> Result<Allocation, Error> {
        let size = self.dimensions(handle)?;

        #[allow(unsafe_code)]
        Ok(unsafe { allocate(handle, size) })
    }

    pub fn draw(
        &mut self,
        item: &Image,
        scale: Transformation,
        pixels: &mut PixmapMut<'_>,
        clip: Rectangle,
    ) {
        let Image::Raster { image, bounds, .. } = item else {
            unreachable!("only raster images enter the layer")
        };
        let physical = item.bounds() * scale;
        if !physical.intersects(&clip) {
            return;
        }
        let cache = self.cache.get_mut();
        let frame = cache.frame;
        let Ok(entry) = cache.entry(&image.handle) else {
            return;
        };

        // The app draws round covers with round pixels, so a full circle needs
        // no corners.
        let target = round(*bounds * scale);
        let side = target.width.min(target.height);
        let radii = <[f32; 4]>::from(image.border_radius * scale.scale_factor())
            .map(|r| if r < side / 2.0 { r } else { 0.0 });

        // An upright image is scaled one time to its display size and
        // then copied to whole pixels.
        let (width, height) = (target.width as u32, target.height as u32);
        let upright = image.rotation.0 == 0.0 && side >= 1.0;
        if upright && width <= entry.size.width && height <= entry.size.height {
            let Some(scaled) = entry.fit(&image.handle, (width, height), frame) else {
                return;
            };
            return rounded(pixels, target, radii, |pixels| {
                let (x, y) = (target.x as i32, target.y as i32);
                crate::text::blit(pixels, x, y, scaled, image.opacity, clip);
            });
        }

        entry.keep = true;
        let Some(source) = entry.source(&image.handle) else {
            return;
        };
        let center = physical.center();
        let angle = image.rotation.0.to_degrees();
        let transform = into_transform(scale)
            .post_rotate_at(angle, center.x, center.y)
            .pre_translate(bounds.x, bounds.y)
            .pre_scale(
                bounds.width / source.width() as f32,
                bounds.height / source.height() as f32,
            );
        rounded(pixels, target, radii, |pixels| {
            clipped(pixels, physical, clip, |pixels| {
                let paint = smooth(image.opacity);
                pixels.draw_pixmap(0, 0, source.as_ref(), &paint, transform, None);
            });
        });
    }

    pub fn trim_cache<'a>(&mut self, shown: impl Iterator<Item = &'a Image>) {
        let shown: FxHashSet<Id> = shown
            .filter_map(|item| match item {
                Image::Raster { image, .. } => Some(image.handle.id()),
                _ => None,
            })
            .collect();
        let Cache { entries, frame } = self.cache.get_mut();
        entries.retain(|id, (seen, entry)| {
            if let Some(entry) = entry {
                match shown.contains(id) {
                    true => entry.scaled.retain(|(used, ..)| used + AGE > *frame),
                    false => entry.scaled.clear(),
                }
                if !std::mem::take(&mut entry.keep) {
                    entry.pixels = None;
                }
            }
            *seen + AGE > *frame
        });
        *frame += 1;
    }
}

impl Cache {
    fn entry(&mut self, handle: &Handle) -> Result<&mut Entry, Error> {
        let load = || {
            let (size, pixels) = match handle {
                Handle::Rgba { width, height, .. } => (Size::new(*width, *height), None),
                Handle::Bytes(_, bytes) => (measure(bytes)?, None),
                Handle::Path(..) => {
                    let pixels = decode(handle)?;
                    (Size::new(pixels.width(), pixels.height()), Some(pixels))
                }
            };
            Some(Entry {
                size,
                pixels,
                scaled: Vec::new(),
                keep: false,
            })
        };
        let entry = self.entries.entry(handle.id());
        let (seen, entry) = entry.or_insert_with(|| (0, load()));
        *seen = self.frame;
        entry.as_mut().ok_or(Error::Empty)
    }
}

impl Entry {
    fn source(&mut self, handle: &Handle) -> Option<&Pixmap> {
        if self.pixels.is_none() {
            self.pixels = decode(handle);
        }
        self.pixels.as_ref()
    }

    fn fit(&mut self, handle: &Handle, wanted: (u32, u32), frame: u64) -> Option<(&Pixmap, bool)> {
        let size = |image: &Pixmap| (image.width(), image.height());
        let found = self
            .scaled
            .iter()
            .position(|(_, copy, _)| size(copy) == wanted);
        let at = match found {
            Some(at) => at,
            None => {
                let mut half: Option<Pixmap> = None;
                while half.as_ref().map(size) != Some(wanted) {
                    let from = match &half {
                        Some(half) => half,
                        None => self.source(handle)?,
                    };
                    let (w, h) = (from.width() / 2, from.height() / 2);
                    let (w, h) = match w < wanted.0 || h < wanted.1 {
                        true => wanted,
                        false => (w, h),
                    };
                    let mut to = Pixmap::new(w, h)?;
                    let (x, y) = (from.width() as f32, from.height() as f32);
                    let scale = Transform::from_scale(w as f32 / x, h as f32 / y);
                    let paint = PixmapPaint {
                        blend_mode: BlendMode::Source,
                        ..smooth(1.0)
                    };
                    to.draw_pixmap(0, 0, from.as_ref(), &paint, scale, None);
                    half = Some(to);
                }
                let half = half?;
                let opaque = half.pixels().iter().all(|pixel| pixel.alpha() == 255);
                self.scaled.truncate(2);
                self.scaled.insert(0, (frame, half, opaque));
                0
            }
        };
        let (used, copy, opaque) = &mut self.scaled[at];
        *used = frame;
        Some((copy, *opaque))
    }
}

fn smooth(opacity: f32) -> PixmapPaint {
    PixmapPaint {
        quality: FilterQuality::Bilinear,
        opacity,
        ..Default::default()
    }
}

// The same size as `decode` gives: EXIF orientations 5 to 8 turn the image.
fn measure(bytes: &[u8]) -> Option<Size<u32>> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes));
    let (width, height) = reader.with_guessed_format().ok()?.into_dimensions().ok()?;
    let exif = exif::Reader::new().read_from_container(&mut std::io::Cursor::new(bytes));
    let field = exif.ok().and_then(|exif| {
        let field = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?;
        field.value.get_uint(0)
    });
    Some(match field {
        Some(5..=8) => Size::new(height, width),
        _ => Size::new(width, height),
    })
}

fn decode(handle: &Handle) -> Option<Pixmap> {
    let image = graphics::image::load(handle).ok()?;
    let size = IntSize::from_wh(image.width(), image.height())?;
    let mut data: Vec<u8> = image.into_raw().into();
    data.truncate(size.width() as usize * size.height() as usize * 4);
    for pixel in data.as_chunks_mut::<4>().0 {
        *pixel = into_pixel(*pixel);
    }
    Pixmap::from_vec(data, size)
}
