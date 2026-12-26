//! Color: the sliders of «Цвет» plus the filter, in a fixed order, the same for the preview and the saved file.
//! Exposure works on linear light; the tone and color sliders work on display values (sRGB), the way they look.

use image::RgbaImage;
use rayon::prelude::*;

use super::doc::{Adjust, EditDoc};
use super::presets;

/// What the color pass does: the user's sliders plus the filter at its strength.
#[derive(Clone, Copy, Debug)]
pub struct ColorPlan {
    pub adjust: Adjust,
    tone: [f32; 3],
    toning: f32,
    split: f32,
}

impl ColorPlan {
    pub fn new(doc: &EditDoc) -> Self {
        let mut adjust = doc.adjust;
        let (mut tone, mut toning, mut split) = ([0.0; 3], 0.0, 0.0);
        if let Some(preset) = presets::find(&doc.preset) {
            let strength = doc.strength.clamp(0.0, 1.0);
            let add = |mine: f32, theirs: f32| (mine + theirs * strength).clamp(-1.0, 1.0);
            let p = preset.adjust;
            adjust.exposure = add(adjust.exposure, p.exposure);
            adjust.brightness = add(adjust.brightness, p.brightness);
            adjust.contrast = add(adjust.contrast, p.contrast);
            adjust.highlights = add(adjust.highlights, p.highlights);
            adjust.shadows = add(adjust.shadows, p.shadows);
            adjust.saturation = add(adjust.saturation, p.saturation);
            adjust.vibrance = add(adjust.vibrance, p.vibrance);
            adjust.warmth = add(adjust.warmth, p.warmth);
            adjust.tint = add(adjust.tint, p.tint);
            adjust.vignette = add(adjust.vignette, p.vignette);
            adjust.sharpness = (adjust.sharpness + p.sharpness * strength).clamp(0.0, 1.0);
            tone = preset.tone;
            toning = preset.toning * strength;
            if presets::split_toning(&doc.preset) {
                split = 0.5 * strength;
            }
        }
        ColorPlan { adjust, tone, toning, split }
    }

    pub fn is_neutral(&self) -> bool {
        self.adjust.is_neutral() && self.toning == 0.0 && self.split == 0.0
    }
}

fn to_linear(value: f32) -> f32 {
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

fn to_display(value: f32) -> f32 {
    let value = value.max(0.0);
    if value <= 0.003_130_8 { value * 12.92 } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 }
}

fn luma(rgb: [f32; 3]) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// One pixel, 0…1 display values in and out. `radius` — distance from the center for the vignette (0 center,
/// 1 corner).
pub fn pixel(plan: &ColorPlan, rgb: [f32; 3], radius: f32) -> [f32; 3] {
    let a = &plan.adjust;
    let mut rgb = rgb;
    if a.exposure != 0.0 {
        let gain = 2_f32.powf(a.exposure * 2.0);
        rgb = rgb.map(|value| to_display(to_linear(value) * gain));
    }
    if a.brightness != 0.0 {
        let gamma = 2_f32.powf(-a.brightness);
        rgb = rgb.map(|value| value.clamp(0.0, 1.0).powf(gamma));
    }
    if a.contrast != 0.0 {
        // Steeper (or flatter) around the middle grey, softly bent toward the ends.
        let k = 1.0 + a.contrast;
        rgb = rgb.map(|value| {
            let centered = value - 0.5;
            (0.5 + centered * k / (1.0 + (k - 1.0).max(0.0) * centered.abs())).clamp(0.0, 1.0)
        });
    }
    if a.highlights != 0.0 || a.shadows != 0.0 {
        let l = luma(rgb).clamp(0.0, 1.0);
        let shadow = (1.0 - l).powi(3);
        let highlight = l.powi(3);
        let shift = a.shadows * 0.45 * shadow + a.highlights * 0.45 * highlight;
        rgb = rgb.map(|value| value + shift * if shift > 0.0 { 1.0 - value } else { value });
    }
    if a.warmth != 0.0 || a.tint != 0.0 {
        rgb[0] += a.warmth * 0.1 + a.tint * 0.05;
        rgb[1] -= a.tint * 0.1;
        rgb[2] += -a.warmth * 0.1 + a.tint * 0.05;
    }
    if a.saturation != 0.0 || a.vibrance != 0.0 {
        let l = luma(rgb);
        let max = rgb[0].max(rgb[1]).max(rgb[2]);
        let min = rgb[0].min(rgb[1]).min(rgb[2]);
        let current = if max > 0.0 { (max - min) / max } else { 0.0 };
        // Vibrance spares what is saturated already (and so skin, which usually is).
        let amount = (1.0 + a.saturation) * (1.0 + a.vibrance * (1.0 - current).powi(2));
        rgb = rgb.map(|value| l + (value - l) * amount.max(0.0));
    }
    if plan.split > 0.0 {
        let l = luma(rgb).clamp(0.0, 1.0);
        let shadows = [0.0, 0.08, 0.1];
        let highs = [0.1, 0.04, -0.06];
        for i in 0..3 {
            rgb[i] += plan.split * (shadows[i] * (1.0 - l) + highs[i] * l);
        }
    }
    if plan.toning > 0.0 {
        let l = luma(rgb);
        for i in 0..3 {
            rgb[i] += (l * plan.tone[i] - rgb[i]) * plan.toning;
        }
    }
    if a.vignette != 0.0 {
        let falloff = (radius * radius).powf(1.3);
        let factor = 1.0 + a.vignette * 0.75 * falloff;
        rgb = if a.vignette < 0.0 { rgb.map(|value| value * factor.max(0.0)) } else { rgb.map(|value| 1.0 - (1.0 - value) * (2.0 - factor)) };
    }
    rgb.map(|value| value.clamp(0.0, 1.0))
}

/// The whole color pass on a frame.
pub fn apply(plan: &ColorPlan, frame: &mut RgbaImage) {
    if plan.is_neutral() {
        return;
    }
    let (width, height) = frame.dimensions();
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let corner = (cx * cx + cy * cy).sqrt().max(1.0);
    frame.par_chunks_mut(width as usize * 4).enumerate().for_each(|(y, row)| {
        let dy = y as f32 + 0.5 - cy;
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            let dx = x as f32 + 0.5 - cx;
            let radius = (dx * dx + dy * dy).sqrt() / corner;
            let rgb = pixel(plan, [px[0], px[1], px[2]].map(|v| v as f32 / 255.0), radius);
            px[0] = (rgb[0] * 255.0).round() as u8;
            px[1] = (rgb[1] * 255.0).round() as u8;
            px[2] = (rgb[2] * 255.0).round() as u8;
        }
    });
    if plan.adjust.sharpness > 0.0 {
        sharpen(frame, plan.adjust.sharpness);
    }
}

/// Unsharp mask with a 3×3 blur: detail = pixel − blur, added back `amount` times.
fn sharpen(frame: &mut RgbaImage, amount: f32) {
    let (width, height) = frame.dimensions();
    if width < 3 || height < 3 {
        return;
    }
    let source = frame.clone();
    let stride = width as usize * 4;
    let src = source.as_raw();
    let strength = amount * 1.5;
    frame.par_chunks_mut(stride).enumerate().for_each(|(y, row)| {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(height as usize - 1);
        for x in 0..width as usize {
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(width as usize - 1);
            for c in 0..3 {
                let mut sum = 0.0;
                for yy in [y0, y, y1] {
                    for xx in [x0, x, x1] {
                        sum += src[yy * stride + xx * 4 + c] as f32;
                    }
                }
                let center = src[y * stride + x * 4 + c] as f32;
                let value = center + (center - sum / 9.0) * strength;
                row[x * 4 + c] = value.round().clamp(0.0, 255.0) as u8;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn neutral_settings_leave_pixels_alone() {
        let plan = ColorPlan::new(&EditDoc::new());
        assert!(plan.is_neutral());
        for value in [0.0, 0.2, 0.5, 0.9, 1.0] {
            let out = pixel(&plan, [value; 3], 0.5);
            assert!((out[0] - value).abs() < 1e-5);
        }
    }

    #[test]
    fn every_slider_moves_the_picture_the_way_its_name_says() {
        let grey = [0.5, 0.5, 0.5];
        let mut doc = EditDoc::new();
        let check = |doc: &EditDoc, rgb: [f32; 3]| pixel(&ColorPlan::new(doc), rgb, 0.0);
        doc.adjust.exposure = 0.5;
        assert!(check(&doc, grey)[0] > 0.6);
        doc.adjust = Adjust { brightness: -0.5, ..Adjust::default() };
        assert!(check(&doc, grey)[0] < 0.45);
        doc.adjust = Adjust { contrast: 0.5, ..Adjust::default() };
        assert!(check(&doc, [0.7; 3])[0] > 0.75 && check(&doc, [0.3; 3])[0] < 0.25);
        doc.adjust = Adjust { warmth: 1.0, ..Adjust::default() };
        let warm = check(&doc, grey);
        assert!(warm[0] > warm[2]);
        doc.adjust = Adjust { saturation: -1.0, ..Adjust::default() };
        let mono = check(&doc, [0.8, 0.2, 0.3]);
        assert!((mono[0] - mono[1]).abs() < 1e-4 && (mono[1] - mono[2]).abs() < 1e-4);
        doc.adjust = Adjust { shadows: 1.0, ..Adjust::default() };
        assert!(check(&doc, [0.1; 3])[0] > 0.2);
        doc.adjust = Adjust { vignette: -1.0, ..Adjust::default() };
        let plan = ColorPlan::new(&doc);
        assert!(pixel(&plan, grey, 1.0)[0] < pixel(&plan, grey, 0.0)[0]);
    }

    #[test]
    fn filters_apply_by_strength_and_sepia_tones_the_picture() {
        let mut doc = EditDoc::new();
        doc.preset = "sepia".into();
        doc.strength = 0.0;
        assert!(ColorPlan::new(&doc).is_neutral());
        doc.strength = 1.0;
        let out = pixel(&ColorPlan::new(&doc), [0.3, 0.6, 0.9], 0.0);
        assert!(out[0] > out[1] && out[1] > out[2], "{out:?}");
        let mut frame = RgbaImage::from_pixel(8, 8, Rgba([60, 120, 200, 77]));
        apply(&ColorPlan::new(&doc), &mut frame);
        assert_eq!(frame.get_pixel(3, 3)[3], 77, "alpha is untouched");
    }

    #[test]
    fn sharpening_raises_edge_contrast() {
        let mut frame = RgbaImage::from_fn(10, 10, |x, _| if x < 5 { Rgba([80, 80, 80, 255]) } else { Rgba([160, 160, 160, 255]) });
        let mut doc = EditDoc::new();
        doc.adjust.sharpness = 1.0;
        apply(&ColorPlan::new(&doc), &mut frame);
        assert!(frame.get_pixel(4, 5)[0] < 80 && frame.get_pixel(5, 5)[0] > 160);
    }
}
