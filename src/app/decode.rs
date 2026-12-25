use std::io::Cursor;
use std::path::Path;

use ::image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, RgbaImage};
use bytes::Bytes;

use super::*;

const BANNER: u32 = 1280;

pub(super) type Decoded = (Option<Color>, image::Handle, usize);

fn write_scaled(img: &RgbaImage, file: &Path, limit: Option<usize>) -> Option<Vec<u8>> {
    use ::image::{RgbImage, buffer::ConvertBuffer, codecs::jpeg::JpegEncoder};
    let mut out = Cursor::new(Vec::new());
    if img.pixels().all(|p| p[3] == 255) {
        let jpeg = JpegEncoder::new_with_quality(&mut out, 90);
        let rgb: RgbImage = img.convert();
        rgb.write_with_encoder(jpeg).ok()?;
    } else if limit.is_none() {
        img.write_to(&mut out, ImageFormat::Png).ok()?;
    } else {
        return None;
    }
    let out = out.into_inner();
    if limit.is_some_and(|limit| out.len() >= limit) {
        return None;
    }
    config::write(file, &out, false).ok()?;
    Some(out)
}

fn cut_circle(img: &mut RgbaImage) {
    let (cx, cy) = (img.width() as f32 / 2.0, img.height() as f32 / 2.0);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        let distance = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
        let alpha = (cx.min(cy) - distance + 0.5).clamp(0.0, 1.0);
        pixel[3] = (pixel[3] as f32 * alpha) as u8;
    }
}

pub(super) fn decode(
    raw: Bytes,
    id: &str,
    size: u32,
    color: Option<Color>,
    file: &Path,
) -> Result<Decoded, String> {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    static SCALED: Mutex<Vec<(u64, image::Handle, usize)>> = Mutex::new(Vec::new());
    let paint = color.is_none() && size >= LARGE;
    let round = id.starts_with("o:");
    let (size, aspect) = match crate::api::crop(id) {
        Some((tenths, _)) => (BANNER, Some(tenths / 10.0)),
        None => (size, id.starts_with("w:").then_some(5.0 / 3.0)),
    };
    let plain = aspect.is_none() && !round;
    let reader = || ImageReader::new(Cursor::new(&raw)).with_guessed_format();
    let png = raw.starts_with(b"\x89PNG");
    if plain
        && !paint
        && !png
        && let Some((w, h)) = reader().ok().and_then(|r| r.into_dimensions().ok())
        && w <= size
        && h <= size
    {
        return Ok((color, image::Handle::from_bytes(raw.clone()), raw.len()));
    }
    let shape = (size, round, aspect.map(f32::to_bits));
    let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one((&raw[..], shape));
    let scaled = SCALED.lock().expect("cover lock");
    let cached = scaled.iter().find(|e| e.0 == hash).cloned();
    drop(scaled);
    if let Some((_, image, bytes)) = cached {
        if let image::Handle::Bytes(_, scaled) = &image
            && !file.exists()
        {
            let _ = config::write(file, scaled, false);
        }
        return Ok((color, image, bytes));
    }
    let decoded = reader().map_err(ImageError::IoError).and_then(|reader| {
        let mut decoder = reader.into_decoder()?;
        let orientation = decoder.orientation()?;
        let mut img = DynamicImage::from_decoder(decoder)?;
        img.apply_orientation(orientation);
        Ok(img)
    });
    let mut img = decoded.map_err(|e| e.to_string())?;
    if let Some(aspect) = aspect {
        let h = ((img.width() as f32 / aspect) as u32).min(img.height());
        let w = ((h as f32 * aspect) as u32).min(img.width());
        img = img.crop_imm((img.width() - w) / 2, (img.height() - h) * 3 / 10, w, h);
    }
    let large = img.width() > size || img.height() > size;
    if large {
        img = img.thumbnail(size, size);
    }
    let color = color.or_else(|| paint.then(|| palette::accent(&img)));
    if plain && !large {
        let small = png.then(|| write_scaled(&img.into_rgba8(), file, Some(raw.len())));
        let raw = small.flatten().map_or(raw, Bytes::from);
        return Ok((color, image::Handle::from_bytes(raw.clone()), raw.len()));
    }
    let mut img = img.into_rgba8();
    if round {
        cut_circle(&mut img);
    }
    let (w, h) = img.dimensions();
    let small = plain.then(|| write_scaled(&img, file, None)).flatten();
    let bytes = small.as_ref().map_or((w * h * 4) as usize, Vec::len);
    let image = match small {
        Some(small) => image::Handle::from_bytes(small),
        None => image::Handle::from_rgba(w, h, img.into_raw()),
    };
    if large && aspect.is_none() && size <= 300 {
        let mut scaled = SCALED.lock().expect("cover lock");
        scaled.truncate(3);
        scaled.insert(0, (hash, image.clone(), bytes));
    }
    Ok((color, image, bytes))
}
