use image::{DynamicImage, GrayImage, RgbImage, imageops::FilterType};

#[derive(Debug)]
pub struct Features {
    pub width: u32,
    pub height: u32,
    pub phash: u64,
    pub luma: GrayImage,
    lab: [f64; 3],
    effective_area: u64,
}

impl Features {
    pub fn from_image(image: &DynamicImage) -> Self {
        let thumb = image.thumbnail_exact(128, 128);
        // A light blur: thin lines (drawings, text) alias differently in thumbnails of different sizes; without it a
        // half-size copy of line art falls to 93–96 % (owner's `tests\images`).
        let luma = image::imageops::blur(&thumb.to_luma8(), 0.8);
        let lab = average_lab(&thumb.to_rgb8());
        let (width, height) = (image.width(), image.height());
        let area = u64::from(width) * u64::from(height);
        let effective_area = if area <= 16_000_000 {
            let pixels = image.as_rgba8().map_or_else(|| std::borrow::Cow::Owned(image.to_rgba8()), std::borrow::Cow::Borrowed);
            super::scale::repeated_pixels(&pixels)
                .map_or(area, |(x, y)| u64::from(width.div_ceil(x)) * u64::from(height.div_ceil(y)))
        } else {
            area
        };
        Self { width, height, phash: phash(&luma), luma, lab, effective_area }
    }
}

pub fn phash(input: &GrayImage) -> u64 {
    let input = image::imageops::resize(input, 32, 32, FilterType::Triangle);
    let basis: [[f64; 32]; 8] =
        std::array::from_fn(|f| std::array::from_fn(|x| ((2 * x + 1) as f64 * f as f64 * std::f64::consts::PI / 64.0).cos()));
    let rows: [[f64; 8]; 32] = std::array::from_fn(|y| {
        std::array::from_fn(|f| (0..32).map(|x| f64::from(input.get_pixel(x as u32, y as u32)[0]) * basis[f][x]).sum())
    });
    let values: [f64; 64] = std::array::from_fn(|i| {
        let (u, v) = (i % 8, i / 8);
        (0..32).map(|y| rows[y][u] * basis[v][y]).sum::<f64>() / 1024.0
    });
    let mut ac = values[1..].to_vec();
    ac.sort_unstable_by(f64::total_cmp);
    values.iter().enumerate().fold(0, |hash, (i, &v)| hash | (u64::from(i != 0 && v > ac[31].max(1e-8)) << i))
}

pub fn ssim(a: &GrayImage, b: &GrayImage) -> f64 {
    if a.dimensions() != b.dimensions() || a.width() == 0 || a.height() == 0 {
        return 0.0;
    }
    let mut total = 0.0;
    let mut windows = 0;
    for y in (0..a.height()).step_by(8) {
        for x in (0..a.width()).step_by(8) {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab, mut n) = (0., 0., 0., 0., 0., 0.);
            for py in y..(y + 8).min(a.height()) {
                for px in x..(x + 8).min(a.width()) {
                    let av = f64::from(a.get_pixel(px, py)[0]);
                    let bv = f64::from(b.get_pixel(px, py)[0]);
                    sa += av;
                    sb += bv;
                    saa += av * av;
                    sbb += bv * bv;
                    sab += av * bv;
                    n += 1.0;
                }
            }
            let (ma, mb) = (sa / n, sb / n);
            let (va, vb, cov) = (saa / n - ma * ma, sbb / n - mb * mb, sab / n - ma * mb);
            total += ((2.0 * ma * mb + 6.5025) * (2.0 * cov + 58.5225)) / ((ma * ma + mb * mb + 6.5025) * (va + vb + 58.5225));
            windows += 1;
        }
    }
    total / f64::from(windows)
}

fn average_lab(image: &RgbImage) -> [f64; 3] {
    fn linear(x: u8) -> f64 {
        let x = f64::from(x) / 255.0;
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    }
    fn lab_curve(x: f64) -> f64 {
        if x > 216.0 / 24_389.0 { x.cbrt() } else { (24_389.0 / 27.0 * x + 16.0) / 116.0 }
    }
    let mut xyz = [0.0; 3];
    for pixel in image.pixels() {
        let [r, g, b] = pixel.0.map(linear);
        xyz[0] += 0.4124564 * r + 0.3575761 * g + 0.1804375 * b;
        xyz[1] += 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
        xyz[2] += 0.0193339 * r + 0.1191920 * g + 0.9503041 * b;
    }
    let n = f64::from(image.width()) * f64::from(image.height());
    let [x, y, z] = [xyz[0] / (n * 0.95047), xyz[1] / n, xyz[2] / (n * 1.08883)].map(lab_curve);
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Match {
    Same,
    /// Probably one picture: recompressed hard, cut a little at the edges, toned. The number — similarity in percent.
    Similar(u32),
    /// One picture in variants: most of the frame matches exactly, and one or two areas differ (another face,
    /// clothes, a caption). The number — similarity in percent.
    Variation(u32),
}

/// SSIM allowing for a copy cut a little at the edges: the larger one is also tried cut by 2–8 % on every side.
pub fn aligned_ssim(a: &GrayImage, b: &GrayImage) -> f64 {
    let plain = ssim(a, b);
    if plain >= 0.97 {
        return plain;
    }
    let cut = |image: &GrayImage, share: f64| {
        let (w, h) = image.dimensions();
        let (dx, dy) = ((f64::from(w) * share).round() as u32, (f64::from(h) * share).round() as u32);
        let part = image::imageops::crop_imm(image, dx, dy, w - 2 * dx, h - 2 * dy).to_image();
        image::imageops::resize(&part, w, h, FilterType::Triangle)
    };
    [0.02, 0.04, 0.06, 0.08]
        .into_iter()
        .flat_map(|share| [ssim(&cut(a, share), b), ssim(a, &cut(b, share))])
        .fold(plain, f64::max)
}

/// The 8×8 tiles of two thumbnails: the share that match closely (tile SSIM ≥ 0.95), the number of connected areas
/// the others form, and the share of the frame those take.
pub fn tile_changes(a: &GrayImage, b: &GrayImage) -> (f64, usize, f64) {
    const GRID: u32 = 8;
    if a.dimensions() != b.dimensions() || a.width() < GRID || a.height() < GRID {
        return (0.0, 0, 1.0);
    }
    let (tw, th) = (a.width() / GRID, a.height() / GRID);
    let mut changed = [[false; GRID as usize]; GRID as usize];
    for ty in 0..GRID {
        for tx in 0..GRID {
            let part = |image: &GrayImage| image::imageops::crop_imm(image, tx * tw, ty * th, tw, th).to_image();
            changed[ty as usize][tx as usize] = ssim(&part(a), &part(b)) < 0.95;
        }
    }
    let count = changed.iter().flatten().filter(|&&c| c).count();
    let mut seen = [[false; GRID as usize]; GRID as usize];
    let mut regions = 0;
    for y in 0..GRID as usize {
        for x in 0..GRID as usize {
            if !changed[y][x] || seen[y][x] {
                continue;
            }
            regions += 1;
            let mut stack = vec![(x, y)];
            seen[y][x] = true;
            while let Some((cx, cy)) = stack.pop() {
                let near = [(cx.wrapping_sub(1), cy), (cx + 1, cy), (cx, cy.wrapping_sub(1)), (cx, cy + 1)];
                for (nx, ny) in near {
                    if nx < GRID as usize && ny < GRID as usize && changed[ny][nx] && !seen[ny][nx] {
                        seen[ny][nx] = true;
                        stack.push((nx, ny));
                    }
                }
            }
        }
    }
    let total = (GRID * GRID) as f64;
    (1.0 - count as f64 / total, regions, count as f64 / total)
}

pub fn compare(a: &Features, b: &Features) -> Option<Match> {
    let (a_aspect, b_aspect) = (f64::from(a.width) / f64::from(a.height), f64::from(b.width) / f64::from(b.height));
    let aspect = a_aspect.min(b_aspect) / a_aspect.max(b_aspect);
    let distance = (a.phash ^ b.phash).count_ones();
    if aspect < 0.90 || distance > 16 {
        return None;
    }
    let score = ssim(&a.luma, &b.luma);
    let delta = a.lab.into_iter().zip(b.lab).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt();
    // 0.96: a half-size copy of a small drawing scores 96.9 % (owner's `tests\images`); different pictures stay below 70.
    if aspect >= 0.99 && distance <= 4 && score >= 0.96 && delta < 3.0 {
        return Some(Match::Same);
    }
    if aspect >= 0.99 {
        let (matching, regions, area) = tile_changes(&a.luma, &b.luma);
        // A changed area covers more tiles than its own size: the tiles on its edge count as changed too.
        // Calibrated on generated pictures (`calibration.rs`): a fifth of the frame repainted gives 31 % of tiles.
        if matching >= 0.60 && (1..=2).contains(&regions) && area <= 0.40 {
            return Some(Match::Variation((score * 100.0).round() as u32));
        }
    }
    let score = aligned_ssim(&a.luma, &b.luma);
    // Pairs from 50 % are kept: the slider of «Похожие» (90 % by default) decides what is shown, without comparing again.
    (distance <= 16 && score >= 0.5).then(|| Match::Similar((score * 100.0).round() as u32))
}

pub fn preferred_copy(a: (&Features, bool, u64), b: (&Features, bool, u64)) -> std::cmp::Ordering {
    a.0.effective_area.cmp(&b.0.effective_area).then_with(|| a.1.cmp(&b.1)).then_with(|| b.2.cmp(&a.2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn compares_a_resize_and_rejects_an_unrelated_pattern() {
        let original = DynamicImage::ImageRgb8(RgbImage::from_fn(160, 100, |x, y| {
            let detail = u32::from((x as i32 - 51).pow(2) + (y as i32 - 68).pow(2) < 33 * 33) * 70;
            let v = (20 + x / 2 + y / 3 + detail) as u8;
            Rgb([v, v, v])
        }));
        let bigger = original.resize_exact(320, 200, FilterType::Triangle);
        let other = original.rotate180();
        let a = Features::from_image(&original);
        let b = Features::from_image(&bigger);
        assert!(matches!(compare(&a, &b), Some(Match::Same | Match::Similar(_))));
        assert_eq!(compare(&a, &Features::from_image(&other)), None);
        assert_eq!(compare(&a, &a), Some(Match::Same));
        assert!(preferred_copy((&a, true, 500), (&a, true, 250)).is_lt());
        assert!(preferred_copy((&a, true, 500), (&a, false, 250)).is_gt());
        let tiled = original.resize_exact(320, 200, FilterType::Nearest);
        assert!(preferred_copy((&a, true, 500), (&Features::from_image(&tiled), true, 1500)).is_gt());
    }

    #[test]
    fn a_color_copy_and_its_gray_version_are_not_identical() {
        let color = DynamicImage::ImageRgb8(RgbImage::from_pixel(100, 100, Rgb([255, 0, 128])));
        let gray = color.grayscale();
        assert_ne!(compare(&Features::from_image(&color), &Features::from_image(&gray)), Some(Match::Same));
    }
}
