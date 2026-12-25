use crate::core::image::{Allocation, Error, Handle, Id, allocate};
use crate::core::{Rectangle, Size, Transformation};
use crate::engine::{clipped, into_pixel, into_transform, round, rounded};
use crate::graphics::{self, Image};

use image::metadata::Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
use image::{ImageDecoder, ImageReader};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::io::Cursor;
use tiny_skia::{FilterQuality, IntSize, Pixmap, PixmapMut, PixmapPaint};
use wide::f32x4;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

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
            let visible = shown.contains(id);
            if visible {
                *seen = *frame;
            }
            if let Some(entry) = entry {
                if !visible {
                    entry.scaled.clear();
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
            let size = match handle {
                Handle::Rgba { width, height, .. } => Size::new(*width, *height),
                Handle::Bytes(_, bytes) => measure(bytes)?,
                Handle::Path(..) => unreachable!("Navify draws no image files"),
            };
            Some(Entry {
                size,
                pixels: None,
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
            self.pixels = decode_jpeg(handle).or_else(|| decode(handle));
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
                if (self.size.width, self.size.height) == wanted {
                    let _ = self.source(handle)?;
                    half = if self.keep {
                        self.pixels.clone()
                    } else {
                        self.pixels.take()
                    };
                }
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
                    half = Some(shrink(from, w, h)?);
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

// The two source pixels and the weight of the second one for each target pixel.
fn taps(from: u32, to: u32) -> Vec<(usize, usize, f32)> {
    let step = 1.0 / (to as f32 / from as f32);
    let near = |at: f32| (at as usize).min(from as usize - 1);
    let tap = |i| {
        let at = (i as f32 + 0.5) * step;
        (near(at - 0.5), near(at - 0.5 + 1.0), (at + 0.5).fract())
    };
    (0..to).map(tap).collect()
}

// The same bytes as `draw_pixmap` with a bilinear filter, in less time: the
// weights of a column are the same in each row, and each source row is
// converted to numbers one time. The vector type is explicit, because the
// size level of the release build makes no vector code from plain loops.
pub(crate) fn shrink(from: &Pixmap, width: u32, height: u32) -> Option<Pixmap> {
    let mut to = Pixmap::new(width, height)?;
    let columns = taps(from.width(), width);
    let source = from.data().as_chunks::<4>().0;
    let mut rows = [0, 1].map(|_| (usize::MAX, Vec::new()));
    let lines = to.data_mut().as_chunks_mut::<4>().0;
    let lines = lines.chunks_exact_mut(width as usize);
    for (line, (y0, y1, fy)) in lines.zip(taps(from.height(), height)) {
        if rows[1].0 == y0 {
            rows.swap(0, 1);
        }
        for ((at, row), y) in rows.iter_mut().zip([y0, y1]) {
            if std::mem::replace(at, y) != y {
                let source = source[y * from.width() as usize..].iter();
                let light = |pixel: &[u8; 4]| f32x4::from(pixel.map(f32::from)) * (1.0 / 255.0);
                row.clear();
                row.extend(source.take(from.width() as usize).map(light));
            }
        }
        let [(_, top), (_, bottom)] = &rows;
        for (pixel, &(x0, x1, fx)) in line.iter_mut().zip(&columns) {
            let sum = top[x0] * ((1.0 - fx) * (1.0 - fy))
                + top[x1] * (fx * (1.0 - fy))
                + bottom[x0] * ((1.0 - fx) * fy)
                + bottom[x1] * (fx * fy);
            // 1.5 * 2^23 puts the nearest integer into the low bits.
            let sum = sum.fast_min(f32x4::ONE) * 255.0 + 12_582_912.0;
            *pixel = sum.to_array().map(|c| c.to_bits() as u8);
        }
    }
    Some(to)
}

// The same size as `decode` gives: some EXIF orientations turn the image.
pub(crate) fn measure(bytes: &[u8]) -> Option<Size<u32>> {
    let reader = ImageReader::new(Cursor::new(bytes));
    let mut decoder = reader.with_guessed_format().ok()?.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    Some(match decoder.orientation() {
        Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH) => Size::new(height, width),
        _ => Size::new(width, height),
    })
}

// The same pixels as `decode` gives, with no copy between the formats. A
// photo with EXIF data can be turned, so it uses `decode`.
pub(crate) fn decode_jpeg(handle: &Handle) -> Option<Pixmap> {
    let Handle::Bytes(_, bytes) = handle else {
        return None;
    };
    let options = DecoderOptions::default().set_strict_mode(false);
    let options = options.jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&bytes[..]), options);
    decoder.decode_headers().ok()?;
    if decoder.input_colorspace() != Some(ColorSpace::YCbCr) || decoder.exif().is_some() {
        return None;
    }
    let (width, height) = decoder.dimensions()?;
    let data = decoder.decode().ok()?;
    Pixmap::from_vec(data, IntSize::from_wh(width as u32, height as u32)?)
}

pub(crate) fn decode(handle: &Handle) -> Option<Pixmap> {
    let image = graphics::image::load(handle).ok()?;
    let size = IntSize::from_wh(image.width(), image.height())?;
    let mut data: Vec<u8> = image.into_raw().into();
    data.truncate(size.width() as usize * size.height() as usize * 4);
    for pixel in data.as_chunks_mut::<4>().0 {
        *pixel = into_pixel(*pixel);
    }
    Pixmap::from_vec(data, size)
}
