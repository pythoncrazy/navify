use std::io::Cursor;
use std::path::Path;

use ::image::buffer::ConvertBuffer;
use ::image::{DynamicImage, ImageDecoder, ImageError, ImageReader, RgbImage, RgbaImage, imageops};
use bytes::Bytes;

use super::*;

const BANNER: u32 = 1280;

pub(super) type Decoded = (Option<Color>, image::Handle, usize);

pub(super) fn fit_size(w: u32, h: u32, max: u32) -> (u32, u32) {
    let ratio = f64::from(max) / f64::from(w.max(h));
    let scale = |n| ((f64::from(n) * ratio).round() as u32).max(1);
    (scale(w), scale(h))
}

fn write_scaled(img: &RgbaImage, file: &Path, limit: Option<usize>) -> Option<Vec<u8>> {
    use ::image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
    let mut out = Vec::new();
    if img.pixels().all(|p| p[3] == 255) {
        let rgb: RgbImage = img.convert();
        rgb.write_with_encoder(JpegEncoder::new_with_quality(&mut out, 90))
            .ok()?;
    } else if limit.is_none() {
        img.write_with_encoder(PngEncoder::new(&mut out)).ok()?;
    } else {
        return None;
    }
    let ok = limit.is_none_or(|n| out.len() < n) && config::write(file, &out, false).is_ok();
    ok.then_some(out)
}

pub(super) fn fast_decode(
    raw: &Bytes,
    id: &str,
    size: u32,
    color: Option<Color>,
) -> Option<Decoded> {
    let paint = color.is_none() && size >= LARGE;
    let plain = crate::api::crop(id).is_none() && !id.starts_with("w:");
    let fit = size.max(crate::api::THUMB);
    (!paint && plain && !raw.starts_with(b"\x89PNG")).then_some(())?;
    let (w, h) = ImageReader::new(Cursor::new(&raw[..]))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    (w > 0 && h > 0 && w <= fit && h <= fit)
        .then(|| (color, image::Handle::from_bytes(raw.clone()), raw.len()))
}

pub(super) fn decode(
    raw: Bytes,
    id: &str,
    size: u32,
    color: Option<Color>,
    file: &Path,
) -> Result<Decoded, String> {
    if let Some(fast) = fast_decode(&raw, id, size, color) {
        return Ok(fast);
    }
    let paint = color.is_none() && size >= LARGE;
    let (size, aspect) = match crate::api::crop(id) {
        Some((tenths, _)) => (BANNER, Some(tenths / 10.0)),
        None => (size, id.starts_with("w:").then_some(5.0 / 3.0)),
    };
    let (plain, png) = (aspect.is_none(), raw.starts_with(b"\x89PNG"));
    let reader = || ImageReader::new(Cursor::new(&raw[..])).with_guessed_format();
    let decoded = reader().map_err(ImageError::IoError).and_then(|reader| {
        let mut decoder = reader.into_decoder()?;
        let orientation = decoder.orientation()?;
        let mut img = DynamicImage::from_decoder(decoder)?;
        img.apply_orientation(orientation);
        Ok(img)
    });
    let img = decoded.map_err(|e| e.to_string())?;
    if img.width() == 0 || img.height() == 0 {
        return Err("The image is empty.".into());
    }
    if plain && img.width() <= size && img.height() <= size {
        let acc = || {
            let rgb = img.as_rgb8();
            rgb.map_or_else(|| palette::accent(&img.to_rgb8()), palette::accent)
        };
        let color = color.or_else(|| paint.then(acc));
        let small = png.then(|| write_scaled(&img.into_rgba8(), file, Some(raw.len())));
        let raw = small.flatten().map_or(raw, Bytes::from);
        return Ok((color, image::Handle::from_bytes(raw.clone()), raw.len()));
    }
    let mut img = img.into_rgba8();
    if let Some(aspect) = aspect {
        let h = ((img.width() as f32 / aspect) as u32).clamp(1, img.height());
        let w = ((h as f32 * aspect) as u32).clamp(1, img.width());
        let (x, y) = ((img.width() - w) / 2, (img.height() - h) * 3 / 10);
        img = imageops::crop_imm(&img, x, y, w, h).to_image();
    }
    let (mut w, mut h) = img.dimensions();
    if w > size || h > size {
        (w, h) = fit_size(w, h, size);
        img = imageops::thumbnail(&img, w, h);
    }
    let color = color.or_else(|| paint.then(|| palette::accent(&img.convert())));
    let small = plain.then(|| write_scaled(&img, file, None)).flatten();
    let bytes = small.as_ref().map_or((w * h * 4) as usize, Vec::len);
    let rgba = || image::Handle::from_rgba(w, h, img.into_raw());
    let handle = small.map_or_else(rgba, image::Handle::from_bytes);
    Ok((color, handle, bytes))
}
