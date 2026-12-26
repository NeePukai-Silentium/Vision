#![allow(dead_code)]

// Cargo.toml: image with the formats used by the application.
#[cfg(test)]
mod calibration;
pub mod optimize;
pub mod scale;
pub mod similarity;

use image::ImageDecoder;

pub fn open(path: &std::path::Path) -> image::ImageResult<image::DynamicImage> {
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(24_000);
    limits.max_image_height = Some(24_000);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    Ok(picture)
}
