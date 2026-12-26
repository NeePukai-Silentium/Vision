use std::io;
use std::path::Path;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, ImageFormat, RgbaImage};

#[derive(Debug)]
pub struct PngPlan {
    pub encoded: Vec<u8>,
    pub original_bytes: u64,
    pub original_size: (u32, u32),
    pub size: (u32, u32),
}

impl PngPlan {
    pub fn saved(&self) -> u64 {
        self.original_bytes.saturating_sub(self.encoded.len() as u64)
    }
}

pub fn inspect_png(path: &Path) -> Result<Option<PngPlan>, String> {
    let original = std::fs::read(path).map_err(|error| error.to_string())?;
    if !plain_png(&original) {
        return Ok(None);
    }
    let image = image::load_from_memory_with_format(&original, ImageFormat::Png).map_err(|error| error.to_string())?;
    let pixels = image.into_rgba8();
    let smaller = super::scale::repeated_pixels(&pixels).map(|factors| super::scale::downsample_blocks(&pixels, factors));
    let target = smaller.as_ref().unwrap_or(&pixels);
    let encoded = encode_png(target).map_err(|error| error.to_string())?;
    if encoded.len() as u128 * 100 > original.len() as u128 * 99 {
        return Ok(None);
    }
    let decoded = image::load_from_memory_with_format(&encoded, ImageFormat::Png).map_err(|error| error.to_string())?;
    if decoded.into_rgba8() != *target {
        return Err("Декодированные пиксели изменились".into());
    }
    Ok(Some(PngPlan { encoded, original_bytes: original.len() as u64, original_size: pixels.dimensions(), size: target.dimensions() }))
}

pub fn encode_png(pixels: &RgbaImage) -> image::ImageResult<Vec<u8>> {
    let mut result = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut result, CompressionType::Best, FilterType::Adaptive);
    if pixels.pixels().all(|pixel| pixel[3] == 255) {
        let rgb: Vec<u8> = pixels.pixels().flat_map(|pixel| [pixel[0], pixel[1], pixel[2]]).collect();
        encoder.write_image(&rgb, pixels.width(), pixels.height(), ExtendedColorType::Rgb8)?;
    } else {
        encoder.write_image(pixels.as_raw(), pixels.width(), pixels.height(), ExtendedColorType::Rgba8)?;
    }
    Ok(result)
}

// Only rewrite static 8-bit PNGs with no metadata that the encoder would discard.
fn plain_png(mut data: &[u8]) -> bool {
    let Some(rest) = data.strip_prefix(b"\x89PNG\r\n\x1a\n") else { return false };
    data = rest;
    while let Some(header) = data.get(..8) {
        let length = u32::from_be_bytes(header[..4].try_into().expect("chunk length")) as usize;
        let kind = &header[4..];
        let Some((chunk, rest)) = data.split_at_checked(length + 12) else { return false };
        match kind {
            b"IHDR" if length == 13 && chunk[16] <= 8 => {}
            b"PLTE" | b"tRNS" | b"IDAT" => {}
            b"IEND" => return length == 0 && rest.is_empty(),
            _ => return false,
        }
        data = rest;
    }
    false
}

pub fn numbered_copy(
    path: &Path,
    label: &str,
    extension: &str,
    mut write: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<std::path::PathBuf> {
    let stem = path.file_stem().unwrap_or_default();
    for number in 1..=9999 {
        let suffix = if number == 1 { format!(" ({label}).{extension}") } else { format!(" ({label} {number}).{extension}") };
        let mut name = stem.to_os_string();
        name.push(suffix);
        let target = path.with_file_name(name);
        match write(&target) {
            Ok(()) => return Ok(target),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "Не удалось подобрать имя копии"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn png_encoding_preserves_pixels_and_alpha() {
        let image = RgbaImage::from_fn(15, 20, |x, y| Rgba([x as u8, y as u8, 50, (x + y) as u8]));
        let output = encode_png(&image).unwrap();
        assert!(plain_png(&output));
        assert_eq!(image::load_from_memory(&output).unwrap().to_rgba8(), image);
    }
}
