//! Turns, flips, straightening and the crop: the frame the rest of the edits work on.

use image::{Rgba, RgbaImage};
use rayon::prelude::*;

use super::doc::EditDoc;

/// Size of the frame after turning and straightening, before the crop.
pub fn framed_size(doc: &EditDoc, width: u32, height: u32) -> (u32, u32) {
    let (w, h) = if doc.turns % 2 == 1 { (height, width) } else { (width, height) };
    let scale = straighten_scale(doc.straighten, w as f32, h as f32);
    (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1))
}

/// Size after the crop (what strokes and texts are placed on).
pub fn cropped_size(doc: &EditDoc, width: u32, height: u32) -> (u32, u32) {
    let (w, h) = framed_size(doc, width, height);
    match crop_pixels(doc.crop, w, h) {
        Some((_, _, cw, ch)) => (cw, ch),
        None => (w, h),
    }
}

/// The largest frame of the same proportions that fits inside the picture turned by `degrees`.
pub fn straighten_scale(degrees: f32, width: f32, height: f32) -> f32 {
    if degrees.abs() < 1e-3 || width <= 0.0 || height <= 0.0 {
        return 1.0;
    }
    let angle = degrees.clamp(-45.0, 45.0).abs().to_radians();
    let (sin, cos) = angle.sin_cos();
    (width / (width * cos + height * sin)).min(height / (width * sin + height * cos))
}

pub fn crop_pixels(crop: Option<[f32; 4]>, width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
    let [left, top, right, bottom] = crop.filter(|crop| crop.iter().all(|value| value.is_finite()))?;
    if width == 0 || height == 0 {
        return None;
    }
    let x = (left.clamp(0.0, 1.0) * width as f32).round().min(width as f32 - 1.0) as u32;
    let y = (top.clamp(0.0, 1.0) * height as f32).round().min(height as f32 - 1.0) as u32;
    let end_x = ((right.clamp(0.0, 1.0) * width as f32).round() as u32).clamp(x + 1, width);
    let end_y = ((bottom.clamp(0.0, 1.0) * height as f32).round() as u32).clamp(y + 1, height);
    let whole = x == 0 && y == 0 && end_x == width && end_y == height;
    (!whole).then_some((x, y, end_x - x, end_y - y))
}

/// Turn, flip and straighten. `with_crop` — also cut to the crop (the crop tool shows the whole frame).
pub fn apply(doc: &EditDoc, source: &RgbaImage, with_crop: bool) -> RgbaImage {
    use image::imageops::{flip_horizontal_in_place, flip_vertical_in_place, rotate90, rotate180, rotate270};
    let mut frame = match doc.turns % 4 {
        1 => rotate90(source),
        2 => rotate180(source),
        3 => rotate270(source),
        _ => source.clone(),
    };
    if doc.flip_horizontal {
        flip_horizontal_in_place(&mut frame);
    }
    if doc.flip_vertical {
        flip_vertical_in_place(&mut frame);
    }
    if doc.straighten.abs() >= 1e-3 {
        frame = straighten(&frame, doc.straighten);
    }
    if with_crop && let Some((x, y, w, h)) = crop_pixels(doc.crop, frame.width(), frame.height()) {
        frame = image::imageops::crop_imm(&frame, x, y, w, h).to_image();
    }
    frame
}

fn straighten(frame: &RgbaImage, degrees: f32) -> RgbaImage {
    let (width, height) = frame.dimensions();
    let scale = straighten_scale(degrees, width as f32, height as f32);
    let out_w = ((width as f32 * scale).round() as u32).max(1);
    let out_h = ((height as f32 * scale).round() as u32).max(1);
    let (sin, cos) = degrees.clamp(-45.0, 45.0).to_radians().sin_cos();
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let (ox, oy) = (out_w as f32 / 2.0, out_h as f32 / 2.0);
    let mut out = RgbaImage::new(out_w, out_h);
    out.par_chunks_mut(out_w as usize * 4).enumerate().for_each(|(y, row)| {
        for x in 0..out_w as usize {
            // The output turns clockwise by `degrees`: sample the source turned back.
            let (u, v) = (x as f32 + 0.5 - ox, y as f32 + 0.5 - oy);
            let sx = u * cos + v * sin + cx - 0.5;
            let sy = -u * sin + v * cos + cy - 0.5;
            let pixel = bilinear(frame, sx, sy);
            row[x * 4..x * 4 + 4].copy_from_slice(&pixel.0);
        }
    });
    out
}

pub fn bilinear(image: &RgbaImage, x: f32, y: f32) -> Rgba<u8> {
    let (width, height) = image.dimensions();
    let x = x.clamp(0.0, width as f32 - 1.0);
    let y = y.clamp(0.0, height as f32 - 1.0);
    let (x0, y0) = (x.floor() as u32, y.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let [a, b, c, d] = [image.get_pixel(x0, y0), image.get_pixel(x1, y0), image.get_pixel(x0, y1), image.get_pixel(x1, y1)];
    Rgba(std::array::from_fn(|i| {
        let top = a[i] as f32 * (1.0 - fx) + b[i] as f32 * fx;
        let bottom = c[i] as f32 * (1.0 - fx) + d[i] as f32 * fx;
        (top * (1.0 - fy) + bottom * fy).round() as u8
    }))
}

/// A crop of the given proportions (width / height), centered, as large as fits in the frame.
pub fn centered_crop(ratio: f32, frame_width: u32, frame_height: u32) -> [f32; 4] {
    let frame = frame_width as f32 / frame_height.max(1) as f32;
    if ratio <= 0.0 || !ratio.is_finite() {
        return [0.0, 0.0, 1.0, 1.0];
    }
    if ratio > frame {
        let h = frame / ratio;
        [0.0, (1.0 - h) / 2.0, 1.0, (1.0 + h) / 2.0]
    } else {
        let w = ratio / frame;
        [(1.0 - w) / 2.0, 0.0, (1.0 + w) / 2.0, 1.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_flips_and_crop_land_on_the_right_pixels() {
        let source = RgbaImage::from_fn(4, 2, |x, y| Rgba([x as u8, y as u8, 0, 255]));
        let mut doc = EditDoc::new();
        doc.turns = 1;
        let turned = apply(&doc, &source, true);
        assert_eq!(turned.dimensions(), (2, 4));
        // Clockwise: the bottom-left source pixel becomes the top-left one.
        assert_eq!(turned.get_pixel(0, 0).0[..2], [0, 1]);
        doc.crop = Some([0.0, 0.5, 1.0, 1.0]);
        let cropped = apply(&doc, &source, true);
        assert_eq!(cropped.dimensions(), (2, 2));
        assert_eq!(cropped_size(&doc, 4, 2), (2, 2));
    }

    #[test]
    fn straightening_shrinks_the_frame_so_no_corner_is_empty() {
        let source = RgbaImage::from_pixel(400, 300, Rgba([200, 10, 10, 255]));
        let mut doc = EditDoc::new();
        doc.straighten = 10.0;
        let result = apply(&doc, &source, true);
        assert_eq!(result.dimensions(), framed_size(&doc, 400, 300));
        assert!(result.width() < 400 && result.height() < 300);
        for (x, y) in [(0, 0), (result.width() - 1, 0), (0, result.height() - 1), (result.width() - 1, result.height() - 1)] {
            assert_eq!(result.get_pixel(x, y).0, [200, 10, 10, 255], "corner {x},{y}");
        }
    }

    #[test]
    fn centered_crop_keeps_the_asked_proportions() {
        let [l, t, r, b] = centered_crop(1.0, 1600, 900);
        let w = (r - l) * 1600.0;
        let h = (b - t) * 900.0;
        assert!((w - h).abs() < 1.0);
        assert_eq!(t, 0.0);
    }
}
