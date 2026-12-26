//! The saved picture's size: in pixels or percent, with or without keeping the proportions, and ready-made
//! sizes. «1080p» means the shorter side becomes 1080 (a portrait photo gets 1080 wide), so a preset fits any
//! orientation.

use fast_image_resize::{images::Image, PixelType, ResizeAlg, ResizeOptions, Resizer, FilterType};
use image::RgbaImage;

/// High-quality scaling (Lanczos3 with correct transparent edges).
pub fn resize(source: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let (width, height) = (width.max(1), height.max(1));
    if source.dimensions() == (width, height) {
        return source.clone();
    }
    let Ok(src) = Image::from_vec_u8(source.width(), source.height(), source.as_raw().clone(), PixelType::U8x4) else {
        return image::imageops::resize(source, width, height, image::imageops::FilterType::Lanczos3);
    };
    let mut dst = Image::new(width, height, PixelType::U8x4);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3)).use_alpha(true);
    if Resizer::new().resize(&src, &mut dst, &options).is_err() {
        return image::imageops::resize(source, width, height, image::imageops::FilterType::Lanczos3);
    }
    RgbaImage::from_raw(width, height, dst.into_vec()).unwrap_or_else(|| image::imageops::resize(source, width, height, image::imageops::FilterType::Lanczos3))
}

/// A ready-made size for the dropdown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preset {
    Original,
    Percent(u32),
    /// The shorter side in pixels.
    Short(u32),
    /// The longer side in pixels.
    Long(u32),
}

pub const PRESETS: &[(Preset, &str)] = &[
    (Preset::Original, "Исходный размер"),
    (Preset::Percent(75), "75 %"),
    (Preset::Percent(50), "50 %"),
    (Preset::Percent(25), "25 %"),
    (Preset::Short(2160), "4K · 2160p"),
    (Preset::Short(1440), "2K · 1440p"),
    (Preset::Short(1080), "Full HD · 1080p"),
    (Preset::Short(720), "HD · 720p"),
    (Preset::Short(480), "480p"),
    (Preset::Long(2048), "Для соцсетей · 2048 по длинной"),
    (Preset::Long(1024), "Для сайта · 1024 по длинной"),
    (Preset::Long(256), "Значок · 256"),
];

/// Size for a preset, keeping the proportions of `base` (the size the edits give).
pub fn preset_size(preset: Preset, base: (u32, u32)) -> (u32, u32) {
    let (w, h) = (base.0.max(1) as f64, base.1.max(1) as f64);
    let scale = match preset {
        Preset::Original => 1.0,
        Preset::Percent(p) => p as f64 / 100.0,
        Preset::Short(side) => side as f64 / w.min(h),
        Preset::Long(side) => side as f64 / w.max(h),
    };
    (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1))
}

/// The other side when one changes and the proportions are kept.
pub fn keep_ratio(base: (u32, u32), width: Option<u32>, height: Option<u32>) -> (u32, u32) {
    let (bw, bh) = (base.0.max(1) as f64, base.1.max(1) as f64);
    match (width, height) {
        (Some(w), _) => (w.max(1), ((w as f64 * bh / bw).round() as u32).max(1)),
        (None, Some(h)) => (((h as f64 * bw / bh).round() as u32).max(1), h.max(1)),
        (None, None) => base,
    }
}

/// Reads what was typed into a size field: «1280», «50 %», «50%», «0,5x». Percent and «x» are of `base`.
pub fn parse_side(text: &str, base: u32) -> Option<u32> {
    let text = text.trim().replace(',', ".").replace(' ', "");
    let value = if let Some(percent) = text.strip_suffix('%') {
        percent.parse::<f64>().ok()? / 100.0 * base as f64
    } else if let Some(times) = text.strip_suffix(['x', 'х', '×']) {
        times.parse::<f64>().ok()? * base as f64
    } else {
        text.parse::<f64>().ok()?
    };
    (value.is_finite() && value >= 1.0 && value <= 30_000.0).then_some(value.round() as u32)
}

/// Upscaling makes the file bigger and the picture no sharper: the window warns about it.
pub fn upscales(target: (u32, u32), base: (u32, u32)) -> bool {
    target.0 > base.0 || target.1 > base.1
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn presets_follow_the_shorter_side_in_any_orientation() {
        assert_eq!(preset_size(Preset::Short(720), (1920, 1080)), (1280, 720));
        assert_eq!(preset_size(Preset::Short(720), (1080, 1920)), (720, 1280));
        assert_eq!(preset_size(Preset::Percent(50), (1001, 501)), (501, 251));
        assert_eq!(preset_size(Preset::Long(256), (1000, 500)), (256, 128));
        assert_eq!(preset_size(Preset::Original, (33, 44)), (33, 44));
    }

    #[test]
    fn typed_sizes_accept_pixels_percent_and_times() {
        assert_eq!(parse_side("1280", 1920), Some(1280));
        assert_eq!(parse_side(" 50 % ", 1920), Some(960));
        assert_eq!(parse_side("0,5x", 1920), Some(960));
        assert_eq!(parse_side("abc", 1920), None);
        assert_eq!(parse_side("0", 1920), None);
        assert_eq!(keep_ratio((1920, 1080), Some(1280), None), (1280, 720));
        assert_eq!(keep_ratio((1920, 1080), None, Some(540)), (960, 540));
    }

    #[test]
    fn resizing_keeps_flat_colors_and_transparency() {
        let source = RgbaImage::from_fn(64, 64, |x, _| if x < 32 { Rgba([255, 0, 0, 255]) } else { Rgba([0, 0, 255, 0]) });
        let small = resize(&source, 16, 16);
        assert_eq!(small.dimensions(), (16, 16));
        assert_eq!(small.get_pixel(2, 8).0, [255, 0, 0, 255]);
        assert_eq!(small.get_pixel(14, 8)[3], 0);
    }
}
