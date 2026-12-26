use image::{DynamicImage, RgbaImage, imageops::FilterType};

pub fn repeated_pixels(image: &RgbaImage) -> Option<(u32, u32)> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let mut horizontal = [true; 17];
    let mut vertical = [true; 17];
    for y in 0..height {
        for x in 0..width {
            let pixel = image.get_pixel(x, y);
            if x > 0 && pixel != image.get_pixel(x - 1, y) {
                for k in 2..=16 {
                    horizontal[k] &= x % k as u32 == 0;
                }
            }
            if y > 0 && pixel != image.get_pixel(x, y - 1) {
                for k in 2..=16 {
                    vertical[k] &= y % k as u32 == 0;
                }
            }
        }
        if !horizontal[2..].contains(&true) && !vertical[2..].contains(&true) {
            return None;
        }
    }
    let best = |valid: &[bool], size| (2..=16).rev().find(|&k| valid[k] && k as u32 <= size).unwrap_or(1) as u32;
    let (x, y) = (best(&horizontal, width), best(&vertical, height));
    (x != 1 || y != 1).then_some((x, y))
}

pub fn downsample_blocks(image: &RgbaImage, (x, y): (u32, u32)) -> RgbaImage {
    RgbaImage::from_fn(image.width().div_ceil(x), image.height().div_ceil(y), |px, py| *image.get_pixel(px * x, py * y))
}

pub fn smooth_scale(image: &DynamicImage) -> Option<f32> {
    let (width, height) = (image.width(), image.height());
    if width < 32 || height < 32 {
        return None;
    }
    let original = image.to_rgba8();
    let regions = [
        (0, 0),
        (width - width.min(256), 0),
        (0, height - height.min(256)),
        (width - width.min(256), height - height.min(256)),
        ((width - width.min(512)) / 2, (height - height.min(512)) / 2),
    ];
    let samples: Vec<_> = regions
        .into_iter()
        .enumerate()
        .map(|(i, (x, y))| {
            let span = if i == 4 { 512 } else { 256 };
            image::imageops::crop_imm(&original, x, y, (width - x).min(span), (height - y).min(span)).to_image()
        })
        .collect();
    let candidate = (5..=19)
        .rev()
        .map(|value| value as f32 * 0.05)
        .take_while(|&scale| samples.iter().all(|sample| round_trip(sample, scale)))
        .filter(|&scale| scale * scale <= 0.75)
        .last()?;
    (5..=19)
        .map(|value| value as f32 * 0.05)
        .filter(|&scale| scale + 0.001 >= candidate && scale * scale <= 0.75)
        .find(|&scale| round_trip(&original, scale))
}

fn round_trip(original: &RgbaImage, scale: f32) -> bool {
    let (width, height) = original.dimensions();
    let small = image::imageops::resize(
        original,
        (width as f32 * scale).round() as u32,
        (height as f32 * scale).round() as u32,
        FilterType::Triangle,
    );
    let restored = image::imageops::resize(&small, width, height, FilterType::Lanczos3);
    let mse = original.as_raw().iter().zip(restored.as_raw()).map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2)).sum::<f64>()
        / original.as_raw().len() as f64;
    let threshold = 255_f64.powi(2) / 10_f64.powf(42.0 / 10.0);
    mse <= threshold
        && super::similarity::ssim(
            &DynamicImage::ImageRgba8(original.clone()).into_luma8(),
            &DynamicImage::ImageRgba8(restored).into_luma8(),
        ) >= 0.995
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn exact_blocks_can_be_reversed_including_a_clipped_edge() {
        let original = RgbaImage::from_fn(11, 13, |x, y| Rgba([x as u8, y as u8, 118, 255]));
        for factors in [(2, 2), (3, 3), (4, 4), (3, 1)] {
            let expanded =
                RgbaImage::from_fn(10 * factors.0 + 1, 12 * factors.1 + 1, |x, y| *original.get_pixel(x / factors.0, y / factors.1));
            assert_eq!(repeated_pixels(&expanded), Some(factors));
            assert_eq!(downsample_blocks(&expanded, factors), original);
        }
    }

    #[test]
    fn high_frequency_details_fail_the_smooth_scale_check() {
        let image = RgbaImage::from_fn(128, 128, |x, y| Rgba([((x + y) % 2 * 255) as u8, 0, 0, 255]));
        assert_eq!(smooth_scale(&DynamicImage::ImageRgba8(image)), None);
    }
}
