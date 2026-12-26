//! Formats the editor writes, the metadata it carries over and how the file is replaced.
//!
//! | Format | Reads | Writes | Notes |
//! |---|---|---|---|
//! | JPEG | yes | yes, quality 1–100 | no transparency (filled with the margin color); EXIF, ICC carried over |
//! | PNG | yes | yes, lossless | RGB when nothing is transparent; ICC and EXIF carried over |
//! | WebP | yes | lossy (quality) and lossless | libwebp; EXIF, ICC carried over |
//! | BMP, TIFF | yes | yes, uncompressed | big files |
//! | GIF | yes (first frame) | yes, 256 colors | still picture |
//! | ICO | yes | yes, up to 256 × 256 | larger pictures are scaled down to fit |

use std::io;
use std::path::{Path, PathBuf};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, ImageFormat, RgbaImage};
use img_parts::{ImageEXIF, ImageICC};

#[path = "../../src/recycle.rs"]
pub mod recycle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    WebpLossy,
    WebpLossless,
    Bmp,
    Tiff,
    Gif,
    Ico,
}

impl Format {
    pub const ALL: [Format; 8] = [Format::Jpeg, Format::Png, Format::WebpLossy, Format::WebpLossless, Format::Bmp, Format::Tiff, Format::Gif, Format::Ico];

    pub fn name(self) -> &'static str {
        match self {
            Format::Jpeg => "JPEG",
            Format::Png => "PNG",
            Format::WebpLossy => "WebP",
            Format::WebpLossless => "WebP без потерь",
            Format::Bmp => "BMP",
            Format::Tiff => "TIFF",
            Format::Gif => "GIF",
            Format::Ico => "ICO",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Png => "png",
            Format::WebpLossy | Format::WebpLossless => "webp",
            Format::Bmp => "bmp",
            Format::Tiff => "tiff",
            Format::Gif => "gif",
            Format::Ico => "ico",
        }
    }

    /// Whether the quality slider means anything.
    pub fn lossy(self) -> bool {
        matches!(self, Format::Jpeg | Format::WebpLossy)
    }

    pub fn keeps_transparency(self) -> bool {
        !matches!(self, Format::Jpeg | Format::Bmp)
    }

    /// The format of the file as it is (by its first bytes, not its name).
    pub fn of_file(bytes: &[u8]) -> Option<Format> {
        Some(match image::guess_format(bytes).ok()? {
            ImageFormat::Jpeg => Format::Jpeg,
            ImageFormat::Png => Format::Png,
            ImageFormat::WebP => {
                // VP8L is lossless WebP.
                if bytes.get(12..16) == Some(b"VP8L") { Format::WebpLossless } else { Format::WebpLossy }
            }
            ImageFormat::Bmp => Format::Bmp,
            ImageFormat::Tiff => Format::Tiff,
            ImageFormat::Gif => Format::Gif,
            ImageFormat::Ico => Format::Ico,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveOptions {
    pub format: Format,
    /// 1–100, for JPEG and lossy WebP.
    pub quality: u8,
    /// What transparent places become in formats without transparency.
    pub matte: [u8; 3],
}

impl SaveOptions {
    pub fn like(format: Format) -> Self {
        SaveOptions { format, quality: if format == Format::WebpLossy { 85 } else { 92 }, matte: [255, 255, 255] }
    }
}

/// Encodes the picture. `original` — the source file's bytes: its EXIF and color profile are carried over.
pub fn encode(picture: &RgbaImage, options: SaveOptions, original: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let (width, height) = picture.dimensions();
    let error = |e: image::ImageError| e.to_string();
    let mut bytes = Vec::new();
    match options.format {
        Format::Jpeg => {
            let rgb = flatten(picture, options.matte);
            let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, options.quality.clamp(1, 100));
            encoder.write_image(&rgb, width, height, ExtendedColorType::Rgb8).map_err(error)?;
        }
        Format::Png => {
            let encoder = PngEncoder::new_with_quality(&mut bytes, CompressionType::Best, FilterType::Adaptive);
            if picture.pixels().all(|p| p[3] == 255) {
                let rgb: Vec<u8> = picture.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
                encoder.write_image(&rgb, width, height, ExtendedColorType::Rgb8).map_err(error)?;
            } else {
                encoder.write_image(picture.as_raw(), width, height, ExtendedColorType::Rgba8).map_err(error)?;
            }
        }
        Format::WebpLossy | Format::WebpLossless => {
            if width > 16_383 || height > 16_383 {
                return Err("WebP хранит картинки не больше 16 383 точек по стороне".into());
            }
            let encoder = webp::Encoder::from_rgba(picture.as_raw(), width, height);
            let memory = if options.format == Format::WebpLossless {
                encoder.encode_lossless()
            } else {
                encoder.encode(options.quality.clamp(1, 100) as f32)
            };
            bytes = memory.to_vec();
        }
        Format::Bmp => {
            let rgb = flatten(picture, options.matte);
            image::codecs::bmp::BmpEncoder::new(&mut bytes).write_image(&rgb, width, height, ExtendedColorType::Rgb8).map_err(error)?;
        }
        Format::Tiff => {
            let mut cursor = io::Cursor::new(&mut bytes);
            image::codecs::tiff::TiffEncoder::new(&mut cursor).write_image(picture.as_raw(), width, height, ExtendedColorType::Rgba8).map_err(error)?;
        }
        Format::Gif => {
            let mut encoder = image::codecs::gif::GifEncoder::new_with_speed(&mut bytes, 10);
            encoder.encode_frame(image::Frame::new(picture.clone())).map_err(error)?;
        }
        Format::Ico => {
            let icon = if width > 256 || height > 256 {
                let scale = 256.0 / width.max(height) as f32;
                super::output::resize(picture, ((width as f32 * scale).round() as u32).max(1), ((height as f32 * scale).round() as u32).max(1))
            } else {
                picture.clone()
            };
            image::codecs::ico::IcoEncoder::new(&mut bytes)
                .write_image(icon.as_raw(), icon.width(), icon.height(), ExtendedColorType::Rgba8)
                .map_err(error)?;
        }
    }
    if let Some(original) = original {
        bytes = carry_metadata(original, bytes, options.format);
    }
    Ok(bytes)
}

/// Transparent places over a solid color, for formats without transparency.
fn flatten(picture: &RgbaImage, matte: [u8; 3]) -> Vec<u8> {
    picture
        .pixels()
        .flat_map(|p| {
            let a = p[3] as u32;
            std::array::from_fn::<u8, 3, _>(|c| ((p[c] as u32 * a + matte[c] as u32 * (255 - a) + 127) / 255) as u8)
        })
        .collect()
}

/// EXIF and the color profile of the source, in the new file. Orientation becomes 1: the turn is in the pixels.
fn carry_metadata(original: &[u8], encoded: Vec<u8>, format: Format) -> Vec<u8> {
    let (exif, icc) = read_metadata(original);
    if exif.is_none() && icc.is_none() {
        return encoded;
    }
    let exif = exif.map(|mut exif| {
        reset_orientation(&mut exif);
        img_parts::Bytes::from(exif)
    });
    let icc = icc.map(img_parts::Bytes::from);
    let input = img_parts::Bytes::from(encoded.clone());
    let output = match format {
        Format::Jpeg => img_parts::jpeg::Jpeg::from_bytes(input).ok().map(|mut file| {
            file.set_exif(exif);
            file.set_icc_profile(icc);
            file.encoder().bytes()
        }),
        Format::Png => img_parts::png::Png::from_bytes(input).ok().map(|mut file| {
            file.set_exif(exif);
            file.set_icc_profile(icc);
            file.encoder().bytes()
        }),
        Format::WebpLossy | Format::WebpLossless => img_parts::webp::WebP::from_bytes(input).ok().map(|mut file| {
            file.set_exif(exif);
            file.set_icc_profile(icc);
            file.encoder().bytes()
        }),
        _ => None,
    };
    output.map(|bytes| bytes.to_vec()).unwrap_or(encoded)
}

fn read_metadata(original: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let input = img_parts::Bytes::copy_from_slice(original);
    let pick = |exif: Option<img_parts::Bytes>, icc: Option<img_parts::Bytes>| (exif.map(|b| b.to_vec()), icc.map(|b| b.to_vec()));
    match Format::of_file(original) {
        Some(Format::Jpeg) => img_parts::jpeg::Jpeg::from_bytes(input).map(|f| pick(f.exif(), f.icc_profile())).unwrap_or_default(),
        Some(Format::Png) => img_parts::png::Png::from_bytes(input).map(|f| pick(f.exif(), f.icc_profile())).unwrap_or_default(),
        Some(Format::WebpLossy | Format::WebpLossless) => {
            img_parts::webp::WebP::from_bytes(input).map(|f| pick(f.exif(), f.icc_profile())).unwrap_or_default()
        }
        _ => (None, None),
    }
}

/// Sets the EXIF orientation (tag 0x0112 of the first directory) to 1 — «as stored».
pub fn reset_orientation(exif: &mut [u8]) {
    let start = if exif.starts_with(b"Exif\0\0") { 6 } else { 0 };
    let tiff = &mut exif[start..];
    if tiff.len() < 8 {
        return;
    }
    let little = &tiff[..2] == b"II";
    if !little && &tiff[..2] != b"MM" {
        return;
    }
    let u16_at = |data: &[u8], at: usize| -> Option<u16> {
        let b = data.get(at..at + 2)?;
        Some(if little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let u32_at = |data: &[u8], at: usize| -> Option<u32> {
        let b = data.get(at..at + 4)?;
        Some(if little { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) })
    };
    let Some(ifd) = u32_at(tiff, 4).map(|v| v as usize) else { return };
    let Some(count) = u16_at(tiff, ifd) else { return };
    for index in 0..count as usize {
        let entry = ifd + 2 + index * 12;
        if u16_at(tiff, entry) == Some(0x0112) && u16_at(tiff, entry + 2) == Some(3) {
            let one = if little { 1u16.to_le_bytes() } else { 1u16.to_be_bytes() };
            if let Some(slot) = tiff.get_mut(entry + 8..entry + 10) {
                slot.copy_from_slice(&one);
            }
            return;
        }
    }
}

pub fn decode(bytes: &[u8]) -> Result<RgbaImage, String> {
    image::load_from_memory(bytes).map(|image| image.into_rgba8()).map_err(|e| e.to_string())
}

/// Where «Сохранить» writes: the same name, with the new extension if the format changed.
pub fn original_target(path: &Path, format: Format, original_format: Option<Format>) -> PathBuf {
    let same_family = |a: Format, b: Format| a.extension() == b.extension();
    match original_format {
        Some(original) if same_family(original, format) => path.to_path_buf(),
        _ => path.with_extension(format.extension()),
    }
}

/// «Сохранить»: the old file goes to the Recycle Bin, the new one takes its place (with the old creation date).
/// Returns the new file's path.
pub fn replace_original(path: &Path, bytes: &[u8], target: &Path) -> io::Result<PathBuf> {
    let dates = recycle::dates(path).ok();
    let parent = target.parent().unwrap_or(Path::new("."));
    let temp = parent.join(format!(".{}.silentium-tmp", target.file_name().unwrap_or_default().to_string_lossy()));
    std::fs::write(&temp, bytes)?;
    if target != path && target.exists() {
        let _ = std::fs::remove_file(&temp);
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("Уже есть файл {}", target.display())));
    }
    if let Err(error) = recycle::to_recycle_bin(path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp, target) {
        return Err(io::Error::other(format!("Прежний файл — в Корзине, новый остался как {}: {error}", temp.display())));
    }
    if let Some(dates) = dates {
        let _ = recycle::restore_dates(target, dates, false);
    }
    Ok(target.to_path_buf())
}

/// «Сохранить как копию»: `Имя (изм.).ext`, `Имя (изм. 2).ext`… next to the source, never over another file.
pub fn save_copy(path: &Path, bytes: &[u8], extension: &str) -> io::Result<PathBuf> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    for number in 1..=9999 {
        let name = if number == 1 { format!("{stem} (изм.).{extension}") } else { format!("{stem} (изм. {number}).{extension}") };
        let target = path.with_file_name(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut file) => {
                use std::io::Write;
                if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
                    drop(file);
                    let _ = std::fs::remove_file(&target);
                    return Err(error);
                }
                return Ok(target);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "Не удалось подобрать имя копии"))
}

/// Human-readable size: «820 КБ», «3,4 МБ».
pub fn human_size(bytes: u64) -> String {
    let value = bytes as f64;
    if value < 1024.0 {
        format!("{bytes} Б")
    } else if value < 1024.0 * 1024.0 {
        format!("{:.0} КБ", value / 1024.0)
    } else if value < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} МБ", value / 1024.0 / 1024.0).replace('.', ",")
    } else {
        format!("{:.2} ГБ", value / 1024.0 / 1024.0 / 1024.0).replace('.', ",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn sample() -> RgbaImage {
        RgbaImage::from_fn(96, 64, |x, y| Rgba([(x * 2) as u8, (y * 3) as u8, ((x + y) % 256) as u8, 255]))
    }

    #[test]
    fn every_format_round_trips() {
        let picture = sample();
        for format in Format::ALL {
            let bytes = encode(&picture, SaveOptions::like(format), None).unwrap_or_else(|e| panic!("{format:?}: {e}"));
            assert_eq!(Format::of_file(&bytes).map(|f| f.extension()), Some(format.extension()), "{format:?}");
            let decoded = decode(&bytes).unwrap();
            assert_eq!(decoded.dimensions(), picture.dimensions(), "{format:?}");
            if !format.lossy() && format != Format::Gif {
                assert_eq!(decoded, picture, "{format:?} is lossless");
            }
        }
    }

    #[test]
    fn lower_quality_gives_a_smaller_file() {
        let picture = RgbaImage::from_fn(256, 256, |x, y| Rgba([((x * y) % 251) as u8, (x ^ y) as u8, (x * 7 % 255) as u8, 255]));
        for format in [Format::Jpeg, Format::WebpLossy] {
            let high = encode(&picture, SaveOptions { quality: 95, ..SaveOptions::like(format) }, None).unwrap().len();
            let low = encode(&picture, SaveOptions { quality: 30, ..SaveOptions::like(format) }, None).unwrap().len();
            assert!(low < high, "{format:?}: {low} vs {high}");
        }
    }

    #[test]
    fn jpeg_fills_transparency_with_the_matte() {
        let picture = RgbaImage::from_pixel(16, 16, Rgba([0, 0, 0, 0]));
        let bytes = encode(&picture, SaveOptions::like(Format::Jpeg), None).unwrap();
        let p = decode(&bytes).unwrap().get_pixel(8, 8).0;
        assert!(p[0] > 245 && p[1] > 245 && p[2] > 245);
    }

    #[test]
    fn exif_is_carried_over_with_orientation_reset() {
        // Minimal EXIF: little-endian TIFF with one entry, orientation 6.
        let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec();
        let mut jpeg = img_parts::jpeg::Jpeg::from_bytes(encode(&sample(), SaveOptions::like(Format::Jpeg), None).unwrap().into()).unwrap();
        jpeg.set_exif(Some(exif.clone().into()));
        let original = jpeg.encoder().bytes().to_vec();
        let saved = encode(&sample(), SaveOptions::like(Format::Jpeg), Some(&original)).unwrap();
        let carried = img_parts::jpeg::Jpeg::from_bytes(saved.into()).unwrap().exif().unwrap().to_vec();
        reset_orientation(&mut exif);
        assert_eq!(carried, exif);
        assert_eq!(exif[18], 1);
    }

    #[test]
    fn copies_never_overwrite_and_the_original_target_follows_the_format() {
        let dir = std::env::temp_dir().join(format!("silentium-editor-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("кот.png");
        std::fs::write(&source, b"x").unwrap();
        let first = save_copy(&source, b"a", "jpg").unwrap();
        let second = save_copy(&source, b"b", "jpg").unwrap();
        assert_eq!(first.file_name().unwrap(), "кот (изм.).jpg");
        assert_eq!(second.file_name().unwrap(), "кот (изм. 2).jpg");
        assert_eq!(std::fs::read(&first).unwrap(), b"a");
        assert_eq!(original_target(&source, Format::Png, Some(Format::Png)), source);
        assert_eq!(original_target(&source, Format::Jpeg, Some(Format::Png)).file_name().unwrap(), "кот.jpg");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes_read_like_a_person_writes_them() {
        assert_eq!(human_size(512), "512 Б");
        assert_eq!(human_size(820 * 1024), "820 КБ");
        assert_eq!(human_size(3_565_158), "3,4 МБ");
    }
}
