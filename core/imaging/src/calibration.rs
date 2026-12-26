//! Checks on generated pictures, with numbers: how the duplicate search sees copies, resizes, conversions and edits
//! of one photo, and what the optimizer finds in stretched pictures. Run with `-- --nocapture` to see the table.

use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

use super::similarity::{self, Features, Match};
use super::{optimize, scale};

/// A deterministic «photo»: sky gradient, soft shapes, sharp edges, fine texture and noise. `seed` changes the scene.
pub fn photo(width: u32, height: u32, seed: u32) -> RgbImage {
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(12_345);
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    let shapes: Vec<(f32, f32, f32, [f32; 3])> = (0..14)
        .map(|_| {
            let x = (random() % 1000) as f32 / 1000.0;
            let y = (random() % 1000) as f32 / 1000.0;
            let r = 0.04 + (random() % 1000) as f32 / 1000.0 * 0.16;
            let c = [(random() % 255) as f32, (random() % 255) as f32, (random() % 255) as f32];
            (x, y, r, c)
        })
        .collect();
    let noise: Vec<f32> = (0..width * height).map(|_| (random() % 17) as f32 - 8.0).collect();
    let tilt = (seed % 7) as f32 * 0.1;
    RgbImage::from_fn(width, height, |x, y| {
        let (fx, fy) = (x as f32 / width as f32, y as f32 / height as f32);
        let mut c = [60.0 + 120.0 * fy + 40.0 * tilt, 110.0 + 80.0 * fx, 200.0 - 90.0 * fy];
        for &(sx, sy, r, color) in &shapes {
            let d = ((fx - sx).powi(2) + (fy - sy).powi(2) * 0.6).sqrt();
            // A soft edge on half the shapes and a sharp one on the rest.
            let a = if r > 0.12 { (1.0 - ((d - r) / 0.02).clamp(0.0, 1.0)).clamp(0.0, 1.0) } else { f32::from(d < r) };
            for i in 0..3 {
                c[i] = c[i] * (1.0 - a * 0.85) + color[i] * a * 0.85;
            }
        }
        let texture = ((x as f32 * 0.9).sin() * (y as f32 * 0.7).cos()) * 6.0 + noise[(y * width + x) as usize];
        Rgb(c.map(|v| (v + texture).clamp(0.0, 255.0) as u8))
    })
}

fn through(image: &DynamicImage, format: ImageFormat, quality: u8) -> DynamicImage {
    let mut bytes = Vec::new();
    match format {
        ImageFormat::Jpeg => {
            let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality);
            image.to_rgb8().write_with_encoder(encoder).unwrap();
        }
        _ => image.write_to(&mut std::io::Cursor::new(&mut bytes), format).unwrap(),
    }
    image::load_from_memory(&bytes).unwrap()
}

fn verdict(result: Option<Match>) -> String {
    match result {
        Some(Match::Same) => "одинаковые".into(),
        Some(Match::Similar(p)) => format!("похожие {p} %"),
        Some(Match::Variation(p)) => format!("вариация {p} %"),
        None => "разные".into(),
    }
}

/// Peak signal to noise ratio in dB between two pictures of the same size (∞ for equal ones).
pub fn psnr(a: &RgbaImage, b: &RgbaImage) -> f64 {
    assert_eq!(a.dimensions(), b.dimensions());
    let mse = a.as_raw().iter().zip(b.as_raw()).map(|(&x, &y)| (f64::from(x) - f64::from(y)).powi(2)).sum::<f64>() / a.as_raw().len() as f64;
    if mse == 0.0 { f64::INFINITY } else { 10.0 * (255.0f64.powi(2) / mse).log10() }
}

#[test]
fn duplicate_search_sees_copies_resizes_and_edits_as_it_should() {
    let base = DynamicImage::ImageRgb8(photo(800, 600, 1));
    let reference = Features::from_image(&base);
    let (w, h) = (base.width(), base.height());

    let mut brighter = base.to_rgb8();
    brighter.pixels_mut().for_each(|p| p.0 = p.0.map(|v| v.saturating_add(18)));
    let mut stamped = base.to_rgb8();
    for y in 470..580 {
        for x in 560..780 {
            stamped.put_pixel(x, y, Rgb([250, 250, 250]));
        }
    }
    let cropped = base.crop_imm(w / 20, h / 20, w - w / 10, h - h / 10);
    let cropped_little = base.crop_imm(w / 50, h / 50, w - w / 25, h - h / 25);
    // «A variation»: a fifth of the frame painted over, like another face or clothes on the same art.
    let mut painted = base.to_rgb8();
    let other = photo(800, 600, 4);
    for y in 120..400 {
        for x in 220..520 {
            painted.put_pixel(x, y, *other.get_pixel(x, y));
        }
    }
    let tilted = base.rotate90().resize_exact(w, h, FilterType::Triangle);

    // (name, picture, what the search must say)
    #[derive(PartialEq, Debug)]
    enum Want {
        Same,
        Similar,
        Variation,
        Different,
    }
    use Want::*;
    let cases: Vec<(&str, DynamicImage, Want)> = vec![
        ("точная копия", base.clone(), Same),
        ("уменьшена в 2 раза", base.resize_exact(w / 2, h / 2, FilterType::Lanczos3), Same),
        ("уменьшена до 128 px", base.resize(128, 128, FilterType::Lanczos3), Same),
        ("увеличена в 2 раза", base.resize_exact(w * 2, h * 2, FilterType::CatmullRom), Same),
        ("растянута ×2 по пикселям", base.resize_exact(w * 2, h * 2, FilterType::Nearest), Same),
        ("PNG → JPEG 95", through(&base, ImageFormat::Jpeg, 95), Same),
        ("JPEG 75", through(&base, ImageFormat::Jpeg, 75), Same),
        ("JPEG 40", through(&base, ImageFormat::Jpeg, 40), Same),
        // Recompressed to blocks, but the same picture: the better copy stays (`preferred_copy`).
        ("JPEG 10", through(&base, ImageFormat::Jpeg, 10), Same),
        ("BMP → PNG", through(&through(&base, ImageFormat::Bmp, 0), ImageFormat::Png, 0), Same),
        ("ярче на 7 %", DynamicImage::ImageRgb8(brighter), Similar),
        ("обрезаны края 2 %", cropped_little, Similar),
        ("обрезаны края 5 %", cropped, Similar),
        ("чёрно-белая", base.grayscale(), Similar),
        ("надпись в углу", DynamicImage::ImageRgb8(stamped), Variation),
        ("перерисована пятая часть", DynamicImage::ImageRgb8(painted), Variation),
        ("отражена", base.fliph(), Different),
        ("повёрнута", tilted, Different),
        ("другой снимок", DynamicImage::ImageRgb8(photo(800, 600, 2)), Different),
        ("другой снимок 2", DynamicImage::ImageRgb8(photo(800, 600, 3)), Different),
        ("другой снимок 3", DynamicImage::ImageRgb8(photo(800, 600, 6)), Different),
    ];
    let mut failures = Vec::new();
    eprintln!("{:<22} {:>6} {:>8} {:>8}  итог", "вариант", "pHash", "SSIM %", "");
    for (name, picture, expected) in &cases {
        let features = Features::from_image(picture);
        let result = similarity::compare(&reference, &features);
        let distance = (reference.phash ^ features.phash).count_ones();
        let ssim = similarity::aligned_ssim(&reference.luma, &features.luma) * 100.0;
        let tiles = similarity::tile_changes(&reference.luma, &features.luma);
        eprintln!("{name:<26} {distance:>6} {ssim:>8.1}   плитки {:>3.0} % / {} обл.  {}", tiles.0 * 100.0, tiles.1, verdict(result));
        let got = match result {
            Some(Match::Same) => Same,
            Some(Match::Similar(_)) => Similar,
            Some(Match::Variation(_)) => Variation,
            None => Different,
        };
        let ok = got == *expected;
        if !ok {
            failures.push(format!("{name}: {}", verdict(result)));
        }
    }
    assert!(failures.is_empty(), "не так, как ожидалось: {failures:?}");
}

#[test]
fn the_better_copy_of_a_duplicate_is_the_real_resolution_not_the_stretched_one() {
    let original = DynamicImage::ImageRgb8(photo(400, 300, 5));
    let stretched = DynamicImage::ImageRgba8(image::imageops::resize(&original.to_rgba8(), 1200, 900, FilterType::Nearest));
    let smaller = original.resize_exact(200, 150, FilterType::Lanczos3);
    let a = Features::from_image(&original);
    let b = Features::from_image(&stretched);
    let c = Features::from_image(&smaller);
    assert_eq!(similarity::compare(&a, &b), Some(Match::Same));
    // A stretched copy has no more real pixels: the original (smaller file) is preferred.
    assert!(similarity::preferred_copy((&a, true, 300_000), (&b, true, 2_000_000)).is_gt());
    // A real bigger picture wins over a smaller one.
    assert!(similarity::preferred_copy((&a, true, 300_000), (&c, true, 80_000)).is_gt());
}

#[test]
fn the_optimizer_finds_stretched_pictures_and_keeps_every_pixel() {
    let original = RgbaImage::from_fn(90, 70, |x, y| Rgba([(x * 3) as u8, (y * 3) as u8, ((x + y) * 2) as u8, 255]));
    for factor in [2, 3, 4] {
        let stretched = image::imageops::resize(&original, 90 * factor, 70 * factor, FilterType::Nearest);
        assert_eq!(scale::repeated_pixels(&stretched), Some((factor, factor)));
        let folder = std::env::temp_dir().join(format!("silentium-optimize-{}-{factor}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("stretched.png");
        // An ordinary, not the best, PNG: as programs usually save.
        let mut bytes = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new_with_quality(
            &mut bytes,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::NoFilter,
        );
        image::ImageEncoder::write_image(encoder, stretched.as_raw(), stretched.width(), stretched.height(), image::ExtendedColorType::Rgba8)
            .unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let plan = optimize::inspect_png(&path).unwrap().expect("a stretched picture can be optimized");
        let saved = plan.saved() as f64 / plan.original_bytes as f64 * 100.0;
        eprintln!("растянута в {factor} раза: {} → {} байт (−{saved:.0} %), {:?} → {:?}", plan.original_bytes, plan.encoded.len(), plan.original_size, plan.size);
        assert_eq!(plan.size, (90, 70));
        let back = image::load_from_memory(&plan.encoded).unwrap().into_rgba8();
        assert_eq!(back, original, "пиксели должны совпасть точно");
        assert!(saved > 50.0);
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[test]
fn smooth_upscales_are_detected_and_real_detail_is_not() {
    // A smooth picture enlarged 2× with a soft filter: the same look fits in half the size.
    let small = DynamicImage::ImageRgb8(photo(300, 220, 9)).blur(1.2);
    let enlarged = small.resize_exact(600, 440, FilterType::CatmullRom);
    let found = scale::smooth_scale(&enlarged);
    eprintln!("плавно увеличена в 2 раза: найден масштаб {found:?}");
    assert!(found.is_some_and(|scale| scale <= 0.75), "{found:?}");
    // A sharp photo with noise at its own resolution: nothing to win.
    let sharp = DynamicImage::ImageRgb8(photo(600, 440, 9));
    assert_eq!(scale::smooth_scale(&sharp), None);
}

/// The owner's pictures (`_Collecta\tests\images`, if found next to the build): each one's copies are found, and
/// matches between different pictures are listed (the folder may hold real duplicates, so they are shown, not failed).
#[test]
fn the_owners_pictures_and_their_copies() {
    let Some(folder) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.ancestors().map(|dir| dir.join("_Collecta").join("tests").join("images")).find(|dir| dir.is_dir()))
    else {
        eprintln!("Папка _Collecta\\tests\\images не найдена — проверка пропущена");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&folder).unwrap().filter_map(Result::ok).map(|entry| entry.path()).collect();
    files.sort();
    let pictures: Vec<_> = files.iter().filter_map(|path| Some((path.file_name()?.to_string_lossy().into_owned(), super::open(path).ok()?))).take(60).collect();
    let features: Vec<_> = pictures.iter().map(|(_, picture)| Features::from_image(picture)).collect();
    let mut missed = Vec::new();
    for ((name, picture), reference) in pictures.iter().zip(&features) {
        let (w, h) = (picture.width(), picture.height());
        for (kind, copy) in [
            ("JPEG 75", through(picture, ImageFormat::Jpeg, 75)),
            ("половина", picture.resize_exact((w / 2).max(1), (h / 2).max(1), FilterType::Lanczos3)),
        ] {
            let other = Features::from_image(&copy);
            let result = similarity::compare(reference, &other);
            if result != Some(Match::Same) {
                let distance = (reference.phash ^ other.phash).count_ones();
                let ssim = similarity::ssim(&reference.luma, &other.luma) * 100.0;
                missed.push(format!("{name} {w}×{h} · {kind}: {} (pHash {distance}, SSIM {ssim:.1})", verdict(result)));
            }
        }
    }
    let mut pairs = 0;
    let mut matches = Vec::new();
    for i in 0..features.len() {
        for j in i + 1..features.len() {
            pairs += 1;
            if let Some(result) = similarity::compare(&features[i], &features[j]) {
                matches.push(format!("{} ~ {}: {}", pictures[i].0, pictures[j].0, verdict(Some(result))));
            }
        }
    }
    eprintln!("картинок {} · пар {pairs} · совпадений между разными файлами {}", pictures.len(), matches.len());
    for line in &matches {
        eprintln!("  {line}");
    }
    for line in &missed {
        eprintln!("  не найдена копия: {line}");
    }
    assert!(missed.is_empty(), "{missed:?}");
}