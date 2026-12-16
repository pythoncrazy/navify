use crate::core::image as raster;
use crate::core::Size;
use crate::engine::{Area, clipped, rounded};
use crate::graphics;

use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::collections::hash_map;
use tiny_skia::{
    ColorU8, FilterQuality, IntSize, Pixmap, PixmapPaint, PixmapRef, Transform,
};

#[derive(Debug, Default)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

impl Pipeline {
    pub fn dimensions(
        &self,
        handle: &raster::Handle,
    ) -> Result<Size<u32>, raster::Error> {
        Ok(self.cache.borrow_mut().allocate(handle)?.size)
    }

    pub fn load(
        &self,
        handle: &raster::Handle,
    ) -> Result<raster::Allocation, raster::Error> {
        let size = self.dimensions(handle)?;

        #[allow(unsafe_code)]
        Ok(unsafe { raster::allocate(handle, size) })
    }

    pub fn draw(
        &mut self,
        item: &graphics::Image,
        scale: crate::core::Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        area: Area,
    ) {
        let graphics::Image::Raster { image, bounds, .. } = item else {
            unreachable!("only raster images enter the layer")
        };
        let bounds = *bounds;
        let physical = item.bounds() * scale;

        if !Area::round_out(physical).touches(area) {
            return;
        }

        let center = physical.center();
        let transform = crate::engine::into_transform(scale).post_rotate_at(
            f32::from(image.rotation).to_degrees(),
            center.x,
            center.y,
        );
        let raster::Image {
            handle,
            filter_method,
            opacity,
            ..
        } = image;

        let cache = self.cache.get_mut();
        let frame = cache.frame;

        let Ok(entry) = cache.allocate(handle) else {
            return;
        };

        // An upright image is scaled one time to its display size and
        // then copied to whole pixels. The edges are rounded, so the copy
        // stays inside the bounds of the image.
        let edge =
            |at: f32, scale: f32, move_by: f32| (at * scale + move_by).round();
        let (sx, sy, tx, ty) =
            (transform.sx, transform.sy, transform.tx, transform.ty);
        let (x, y) = (edge(bounds.x, sx, tx), edge(bounds.y, sy, ty));
        let width = edge(bounds.x + bounds.width, sx, tx) - x;
        let height = edge(bounds.y + bounds.height, sy, ty) - y;

        // The app draws round covers with round pixels, so a full circle needs
        // no corners.
        let side = width.min(height);
        let radii = <[f32; 4]>::from(image.border_radius)
            .map(|r| if r * sx < side / 2.0 { r * sx } else { 0.0 });
        let target = Area {
            left: x as i32,
            top: y as i32,
            right: (x + width) as i32,
            bottom: (y + height) as i32,
        };

        if !transform.has_skew()
            && *filter_method == raster::FilterMethod::Linear
            && width >= 1.0
            && height >= 1.0
            && width as u32 <= entry.size.width
            && height as u32 <= entry.size.height
            && let Some(scaled) = entry.fit(handle, width as u32, height as u32, frame)
        {
            return rounded(pixels, target, radii, |pixels| {
                let (x, y) = (target.left, target.top);
                crate::text::blit(pixels, x, y, scaled, *opacity, area);
            });
        }

        entry.keep = true;

        let Some(image) = entry.image(handle) else {
            return;
        };

        let transform = transform.pre_translate(bounds.x, bounds.y).pre_scale(
            bounds.width / image.width() as f32,
            bounds.height / image.height() as f32,
        );

        let quality = match filter_method {
            raster::FilterMethod::Linear => FilterQuality::Bilinear,
            raster::FilterMethod::Nearest => FilterQuality::Nearest,
        };

        rounded(pixels, target, radii, |pixels| {
            clipped(pixels, physical, area, |pixels| {
                pixels.draw_pixmap(
                    0,
                    0,
                    image,
                    &PixmapPaint {
                        quality,
                        opacity: *opacity,
                        ..Default::default()
                    },
                    transform,
                    None,
                );
            });
        });
    }

    pub fn trim_cache(&mut self) {
        self.cache.get_mut().trim();
    }
}

// Entries and copies that were not used in the last `AGE` frames are
// dropped. A partial redraw thus keeps the covers that are on screen but
// outside the damage area. Full-size pixels are dropped after each frame,
// because a window at rest draws no next frame.
const AGE: u64 = 30;

#[derive(Debug, Default)]
struct Cache {
    entries: FxHashMap<raster::Id, Slot>,
    frame: u64,
}

// An image that does not decode has no entry.
#[derive(Debug)]
struct Slot {
    last_use: u64,
    entry: Option<Entry>,
}

impl Cache {
    pub fn allocate(
        &mut self,
        handle: &raster::Handle,
    ) -> Result<&mut Entry, raster::Error> {
        let last_use = self.frame;
        let slot = match self.entries.entry(handle.id()) {
            hash_map::Entry::Occupied(slot) => slot.into_mut(),
            hash_map::Entry::Vacant(slot) => {
                let entry = match decode(handle) {
                    Ok(pixels) => Entry {
                        size: Size::new(pixels.width(), pixels.height()),
                        pixels: Some(pixels),
                        ..Entry::default()
                    },
                    Err(err) => {
                        if !matches!(err, raster::Error::Empty) {
                            let _ = slot.insert(Slot {
                                last_use,
                                entry: None,
                            });
                        }
                        return Err(err);
                    }
                };
                slot.insert(Slot {
                    last_use,
                    entry: Some(entry),
                })
            }
        };
        slot.last_use = last_use;
        slot.entry.as_mut().ok_or(raster::Error::Empty)
    }

    fn trim(&mut self) {
        let frame = self.frame;

        self.entries.retain(|_, slot| {
            if let Some(entry) = &mut slot.entry {
                entry.scaled.retain(|copy| copy.last_use + AGE > frame);

                if !std::mem::take(&mut entry.keep) {
                    entry.pixels = None;
                }
            }

            slot.last_use + AGE > frame
        });

        self.frame += 1;
    }
}

fn decode(handle: &raster::Handle) -> Result<Pixmap, raster::Error> {
    let image = graphics::image::load(handle)?;
    let size = IntSize::from_wh(image.width(), image.height())
        .ok_or(raster::Error::Empty)?;
    let len = size.width() as usize * size.height() as usize * 4;
    let mut data: Vec<u8> = match handle {
        raster::Handle::Rgba { .. } => image.as_raw()[..len].to_vec(),
        _ => image.into_raw().into(),
    };
    for pixel in data.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *pixel;
        *pixel = bytemuck::cast(ColorU8::from_rgba(b, g, r, a).premultiply());
    }
    Pixmap::from_vec(data, size).ok_or(raster::Error::Empty)
}

#[derive(Debug, Default)]
struct Entry {
    size: Size<u32>,
    pixels: Option<Pixmap>,
    scaled: Vec<Scaled>,
    keep: bool,
}

#[derive(Debug)]
struct Scaled {
    pixels: Pixmap,
    last_use: u64,
}

impl Scaled {
    fn has_size(&self, width: u32, height: u32) -> bool {
        self.pixels.width() == width && self.pixels.height() == height
    }
}

impl Entry {
    fn image(&mut self, handle: &raster::Handle) -> Option<PixmapRef<'_>> {
        if self.pixels.is_none() {
            if !matches!(handle, raster::Handle::Path(..))
                && let Some(at) = self.scaled.iter().position(|copy| {
                    copy.has_size(self.size.width, self.size.height)
                })
            {
                return Some(self.scaled[at].pixels.as_ref());
            }
            let image = decode(handle).ok()?;
            let size = Size::new(image.width(), image.height());
            if self.size != size {
                self.size = size;
                self.scaled.clear();
            }
            self.pixels = Some(image);
        }
        self.pixels.as_ref().map(Pixmap::as_ref)
    }

    fn fit(
        &mut self,
        handle: &raster::Handle,
        width: u32,
        height: u32,
        frame: u64,
    ) -> Option<PixmapRef<'_>> {
        let wanted = (width, height);
        let fits = |copy: &Scaled| copy.has_size(width, height);
        if let Some(at) = self.scaled.iter().position(fits) {
            self.scaled[at].last_use = frame;
            return Some(self.scaled[at].pixels.as_ref());
        }
        let image = self.image(handle)?;
        let scaled = if (image.width(), image.height()) == wanted {
            self.pixels.take()?
        } else {
            let mut half: Option<Pixmap> = None;
            loop {
                let from = half.as_ref().map_or(image, Pixmap::as_ref);
                let (w, h) = (from.width() / 2, from.height() / 2);
                let (w, h) =
                    if w < width || h < height { wanted } else { (w, h) };
                let mut to = Pixmap::new(w, h)?;
                let scale = Transform::from_scale(
                    w as f32 / from.width() as f32,
                    h as f32 / from.height() as f32,
                );
                let paint = PixmapPaint {
                    quality: FilterQuality::Bilinear,
                    ..Default::default()
                };
                to.draw_pixmap(0, 0, from, &paint, scale, None);
                if (w, h) == wanted {
                    break to;
                }
                half = Some(to);
            }
        };
        self.scaled.truncate(2);
        let copy = Scaled {
            pixels: scaled,
            last_use: frame,
        };
        self.scaled.insert(0, copy);
        Some(self.scaled[0].pixels.as_ref())
    }
}
