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
        let rgb: RgbImage = img.convert();
        rgb.write_with_encoder(JpegEncoder::new_with_quality(&mut out, 90))
            .ok()?;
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
    let (size, aspect) = match crate::api::crop(id) {
        Some((tenths, _)) => (BANNER, Some(tenths / 10.0)),
        None => (size, id.starts_with("w:").then_some(5.0 / 3.0)),
    };
    let plain = aspect.is_none();
    let reader = || ImageReader::new(Cursor::new(&raw)).with_guessed_format();
    let png = raw.starts_with(b"\x89PNG");
    let fit = size.max(crate::api::THUMB);
    if plain
        && !paint
        && !png
        && let Some((w, h)) = reader().ok().and_then(|r| r.into_dimensions().ok())
        && w <= fit
        && h <= fit
    {
        return Ok((color, image::Handle::from_bytes(raw.clone()), raw.len()));
    }
    let shape = (size, aspect.map(f32::to_bits));
    let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one((&raw[..], shape));
    let cached = SCALED
        .lock()
        .expect("cover lock")
        .iter()
        .find(|e| e.0 == hash)
        .cloned();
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
    let img = img.into_rgba8();
    let (w, h) = img.dimensions();
    let small = plain.then(|| write_scaled(&img, file, None)).flatten();
    let bytes = small.as_ref().map_or((w * h * 4) as usize, Vec::len);
    let image = small.map_or_else(
        || image::Handle::from_rgba(w, h, img.into_raw()),
        image::Handle::from_bytes,
    );
    if large && aspect.is_none() && size <= 300 {
        let mut scaled = SCALED.lock().expect("cover lock");
        scaled.truncate(3);
        scaled.insert(0, (hash, image.clone(), bytes));
    }
    Ok((color, image, bytes))
}
