use anyhow::{ensure, Context, Result};
use image::{
    codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder},
    imageops::FilterType,
    DynamicImage, GenericImageView, ImageEncoder, ImageFormat, ImageReader, Limits,
};
use std::{fs, io::Cursor, path::Path};

pub const MAX_UPLOAD: usize = 5 * 1024 * 1024;
pub const URL_PREFIX: &str = "/api/v1/logos/";

pub struct Logo {
    pub full: Vec<u8>,
    pub thumb: Vec<u8>,
    pub dominant: String,
    pub accent: String,
}

fn decode_image(bytes: &[u8]) -> Result<DynamicImage> {
    ensure!(bytes.len() <= MAX_UPLOAD, "Logo en fazla 5 MB olabilir");
    let format = image::guess_format(bytes).context("Logo PNG, JPEG veya WebP olmalı")?;
    ensure!(
        matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
        ),
        "Logo PNG, JPEG veya WebP olmalı"
    );
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().context("Logo görüntüsü çözülemedi")
}

fn encode_png_fast(image: &DynamicImage) -> Result<Vec<u8>> {
    let rgba = image.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = Vec::with_capacity((w * h) as usize);
    let encoder = PngEncoder::new_with_quality(
        &mut out,
        CompressionType::Fast,
        PngFilterType::Adaptive,
    );
    encoder.write_image(rgba.as_raw(), w, h, image::ExtendedColorType::Rgba8)?;
    Ok(out)
}

pub fn process(bytes: &[u8]) -> Result<Logo> {
    let image = decode_image(bytes)?;
    let (w, h) = image.dimensions();
    let size = w.min(h);
    let cropped = image.crop_imm((w - size) / 2, (h - size) / 2, size, size);
    let full = cropped.resize_exact(512, 512, FilterType::Lanczos3);
    let thumb = full.resize_exact(128, 128, FilterType::Lanczos3);
    let (dominant, accent) = colors(&thumb);
    let png = |image: DynamicImage| -> Result<Vec<u8>> {
        let mut data = Cursor::new(Vec::new());
        image.write_to(&mut data, ImageFormat::Png)?;
        Ok(data.into_inner())
    };
    Ok(Logo {
        full: png(full)?,
        thumb: png(thumb)?,
        dominant,
        accent,
    })
}

/// Fast aspect-preserving sanitizer for DAB+ MOT SlideShow images.
/// Avoids upscaling small (e.g. 320x240) slides and uses fast PNG encoding
/// so over-the-air slides reach the UI with minimal latency and smaller payloads.
pub fn process_dab_slide(bytes: &[u8]) -> Result<Logo> {
    let image = decode_image(bytes)?;
    let (w, h) = image.dimensions();
    let full = if w > 512 || h > 512 {
        image.resize(512, 512, FilterType::Triangle)
    } else {
        image
    };
    let thumb = if full.width() > 128 || full.height() > 128 {
        full.resize(128, 128, FilterType::Triangle)
    } else {
        full.clone()
    };
    let (dominant, accent) = colors(&thumb);
    Ok(Logo {
        full: encode_png_fast(&full)?,
        thumb: encode_png_fast(&thumb)?,
        dominant,
        accent,
    })
}

fn colors(image: &DynamicImage) -> (String, String) {
    let mut bins = vec![([0_u32; 3], 0_u32, 0_u32); 4096];
    for pixel in image.to_rgba8().pixels() {
        if pixel[3] < 100 {
            continue;
        }
        let [r, g, b, a] = pixel.0.map(u32::from);
        let bin = ((r >> 4) << 8 | (g >> 4) << 4 | b >> 4) as usize;
        let saturation = r.max(g).max(b) - r.min(g).min(b);
        let entry = &mut bins[bin];
        entry.0[0] += r * a;
        entry.0[1] += g * a;
        entry.0[2] += b * a;
        entry.1 += a;
        entry.2 += a * (96 + saturation);
    }
    let candidates: Vec<_> = bins
        .into_iter()
        .filter(|bin| bin.1 > 0)
        .map(|(sum, count, score)| (sum.map(|ch| ((ch + count / 2) / count) as u8), score))
        .collect();
    let dominant = candidates
        .iter()
        .max_by_key(|bin| bin.1)
        .map_or([37, 51, 81], |bin| bin.0);
    let distance = |pixel: [u8; 3]| {
        pixel
            .iter()
            .zip(dominant)
            .map(|(&channel, base)| u32::from(channel.abs_diff(base)))
            .sum::<u32>()
    };
    let accent = candidates
        .iter()
        .filter(|bin| distance(bin.0) > 90)
        .max_by_key(|bin| u64::from(bin.1) * u64::from(distance(bin.0)))
        .map_or_else(
            || dominant.map(|base| if base < 150 { base + 60 } else { base - 70 }),
            |bin| bin.0,
        );
    let rgb = |[r, g, b]: [u8; 3]| format!("#{r:02X}{g:02X}{b:02X}");
    (rgb(dominant), rgb(accent))
}

pub fn save(dir: &Path, logo: &Logo) -> Result<(String, String)> {
    let hash = hex::encode(rand::random::<[u8; 16]>());
    let name = format!("{hash}.png");
    let thumb = format!("{hash}-thumb.png");
    fs::write(dir.join(&name), &logo.full)?;
    if let Err(error) = fs::write(dir.join(&thumb), &logo.thumb) {
        let _ = fs::remove_file(dir.join(&name));
        let _ = fs::remove_file(dir.join(&thumb));
        return Err(error.into());
    }
    Ok((
        format!("{URL_PREFIX}{name}"),
        format!("{URL_PREFIX}{thumb}"),
    ))
}

pub fn valid_filename(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    let stem = stem.strip_suffix("-thumb").unwrap_or(stem);
    stem.len() == 32 && stem.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn exists(dir: &Path, url: Option<&str>) -> bool {
    url.and_then(|url| url.strip_prefix(URL_PREFIX))
        .filter(|name| valid_filename(name))
        .is_some_and(|name| dir.join(name).is_file())
}

pub fn remove(dir: &Path, url: Option<&str>) {
    if let Some(name) = url
        .and_then(|url| url.strip_prefix(URL_PREFIX))
        .filter(|name| valid_filename(name))
    {
        let _ = fs::remove_file(dir.join(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_and_extract_two_colors() {
        let diagram = image::RgbImage::from_fn(120, 100, |x, _| {
            image::Rgb(if !(10..110).contains(&x) {
                [250, 250, 250]
            } else if x < 80 {
                [220, 20, 40]
            } else {
                [10, 70, 230]
            })
        });
        let mut input = Cursor::new(Vec::new());
        DynamicImage::from(diagram)
            .write_to(&mut input, ImageFormat::Png)
            .unwrap();
        let logo = process(input.get_ref()).unwrap();
        assert_eq!(
            image::load_from_memory(&logo.full).unwrap().dimensions(),
            (512, 512)
        );
        assert_eq!(
            image::load_from_memory(&logo.thumb).unwrap().dimensions(),
            (128, 128)
        );
        assert_eq!(logo.dominant, "#DC1428");
        assert_eq!(logo.accent, "#0A46E6");
        assert!(process(b"not an image").is_err());
    }

    #[test]
    fn dab_slide_preserves_aspect_without_upscaling() {
        let slide = image::RgbImage::from_fn(320, 240, |x, _| {
            image::Rgb(if x < 200 { [20, 90, 210] } else { [240, 180, 30] })
        });
        let mut jpeg = Cursor::new(Vec::new());
        DynamicImage::from(slide)
            .write_to(&mut jpeg, ImageFormat::Jpeg)
            .unwrap();
        let processed = process_dab_slide(jpeg.get_ref()).unwrap();
        assert_eq!(
            image::load_from_memory(&processed.full).unwrap().dimensions(),
            (320, 240)
        );
        assert_eq!(
            image::load_from_memory(&processed.thumb)
                .unwrap()
                .dimensions(),
            (128, 96)
        );
        let huge = image::RgbImage::from_pixel(800, 600, image::Rgb([10, 140, 200]));
        let mut png = Cursor::new(Vec::new());
        DynamicImage::from(huge)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let downscaled = process_dab_slide(png.get_ref()).unwrap();
        assert_eq!(
            image::load_from_memory(&downscaled.full)
                .unwrap()
                .dimensions(),
            (512, 384)
        );
    }
}
