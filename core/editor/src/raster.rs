//! Strokes and texts drawn in the saved picture's own resolution, so they never get blurry.
//! Strokes — tiny-skia; texts — ab_glyph with the Windows fonts (and `Core\fonts` in development).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use image::RgbaImage;
use tiny_skia::{BlendMode, Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Shader, Stroke as SkStroke, Transform};

use super::doc::{Align, Stroke, StrokeMode, TextEffect, TextItem};

// ---------------------------------------------------------------- strokes

/// All strokes over a picture of `width × height`.
pub fn draw_strokes(picture: &mut RgbaImage, strokes: &[Stroke]) {
    if strokes.is_empty() {
        return;
    }
    let (width, height) = picture.dimensions();
    let Some(mut layer) = Pixmap::new(width, height) else { return };
    let short = width.min(height) as f32;
    for stroke in strokes {
        let Some(path) = stroke_path(&stroke.points, width as f32, height as f32) else { continue };
        let line = SkStroke { width: (stroke.width * short).max(0.5), line_cap: LineCap::Round, line_join: LineJoin::Round, ..SkStroke::default() };
        match stroke.mode {
            StrokeMode::Eraser => {
                let paint = Paint { blend_mode: BlendMode::Clear, anti_alias: true, ..Paint::default() };
                layer.stroke_path(&path, &paint, &line, Transform::identity(), None);
            }
            StrokeMode::Brush | StrokeMode::Marker => {
                // The whole stroke goes on its own layer at full strength first, so where it crosses itself
                // the color does not pile up; then the layer goes on with the stroke's opacity.
                let Some(mut own) = Pixmap::new(width, height) else { continue };
                let [r, g, b, _] = stroke.color;
                let paint = Paint { shader: Shader::SolidColor(Color::from_rgba8(r, g, b, 255)), anti_alias: true, ..Paint::default() };
                own.stroke_path(&path, &paint, &line, Transform::identity(), None);
                let opacity = if stroke.mode == StrokeMode::Marker { stroke.opacity.min(0.6) } else { stroke.opacity };
                let paint = PixmapPaint { opacity: opacity.clamp(0.0, 1.0), ..PixmapPaint::default() };
                layer.draw_pixmap(0, 0, own.as_ref(), &paint, Transform::identity(), None);
            }
        }
    }
    composite_premultiplied(picture, layer.data(), 0, 0, width, height);
}

/// A smooth path through the points (Catmull-Rom as cubic Béziers). A single point is a dot.
fn stroke_path(points: &[[f32; 2]], width: f32, height: f32) -> Option<tiny_skia::Path> {
    let pts: Vec<(f32, f32)> = points.iter().map(|[x, y]| (x * width, y * height)).collect();
    let first = *pts.first()?;
    let mut builder = PathBuilder::new();
    builder.move_to(first.0, first.1);
    if pts.len() == 1 {
        builder.line_to(first.0 + 0.01, first.1);
        return builder.finish();
    }
    for i in 0..pts.len() - 1 {
        let p0 = pts[i.saturating_sub(1)];
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = pts[(i + 2).min(pts.len() - 1)];
        let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, p1.1 + (p2.1 - p0.1) / 6.0);
        let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, p2.1 - (p3.1 - p1.1) / 6.0);
        builder.cubic_to(c1.0, c1.1, c2.0, c2.1, p2.0, p2.1);
    }
    builder.finish()
}

/// Premultiplied RGBA (tiny-skia) over straight RGBA (image), at (x, y).
fn composite_premultiplied(target: &mut RgbaImage, source: &[u8], x: u32, y: u32, width: u32, height: u32) {
    let (tw, th) = target.dimensions();
    for sy in 0..height {
        let ty = y + sy;
        if ty >= th {
            break;
        }
        for sx in 0..width {
            let tx = x + sx;
            if tx >= tw {
                break;
            }
            let i = (sy * width + sx) as usize * 4;
            let sa = source[i + 3] as f32 / 255.0;
            if sa == 0.0 {
                continue;
            }
            let pixel = target.get_pixel_mut(tx, ty);
            let da = pixel[3] as f32 / 255.0;
            let oa = sa + da * (1.0 - sa);
            for c in 0..3 {
                let premul = source[i + c] as f32 / 255.0;
                let value = (premul + pixel[c] as f32 / 255.0 * da * (1.0 - sa)) / oa.max(1e-6);
                pixel[c] = (value * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            pixel[3] = (oa * 255.0).round() as u8;
        }
    }
}

// ---------------------------------------------------------------- fonts

#[derive(Clone)]
pub struct FontSet {
    regular: FontArc,
    bold: Option<FontArc>,
    italic: Option<FontArc>,
    bold_italic: Option<FontArc>,
}

impl FontSet {
    /// The font file for the style and whether bold / italic must be faked.
    fn pick(&self, bold: bool, italic: bool) -> (&FontArc, bool, bool) {
        match (bold, italic) {
            (true, true) => match (&self.bold_italic, &self.bold, &self.italic) {
                (Some(font), _, _) => (font, false, false),
                (None, Some(font), _) => (font, false, true),
                (None, None, Some(font)) => (font, true, false),
                _ => (&self.regular, true, true),
            },
            (true, false) => self.bold.as_ref().map_or((&self.regular, true, false), |font| (font, false, false)),
            (false, true) => self.italic.as_ref().map_or((&self.regular, false, true), |font| (font, false, false)),
            (false, false) => (&self.regular, false, false),
        }
    }
}

/// Windows fonts that are on every Windows 10/11: name, regular, bold, italic, bold italic.
const SYSTEM_FONTS: &[(&str, &str, &str, &str, &str)] = &[
    ("Arial", "arial.ttf", "arialbd.ttf", "ariali.ttf", "arialbi.ttf"),
    ("Impact", "impact.ttf", "", "", ""),
    ("Segoe UI", "segoeui.ttf", "segoeuib.ttf", "segoeuii.ttf", "segoeuiz.ttf"),
    ("Calibri", "calibri.ttf", "calibrib.ttf", "calibrii.ttf", "calibriz.ttf"),
    ("Verdana", "verdana.ttf", "verdanab.ttf", "verdanai.ttf", "verdanaz.ttf"),
    ("Tahoma", "tahoma.ttf", "tahomabd.ttf", "", ""),
    ("Trebuchet MS", "trebuc.ttf", "trebucbd.ttf", "trebucit.ttf", "trebucbi.ttf"),
    ("Georgia", "georgia.ttf", "georgiab.ttf", "georgiai.ttf", "georgiaz.ttf"),
    ("Times New Roman", "times.ttf", "timesbd.ttf", "timesi.ttf", "timesbi.ttf"),
    ("Comic Sans MS", "comic.ttf", "comicbd.ttf", "comici.ttf", "comicz.ttf"),
    ("Courier New", "cour.ttf", "courbd.ttf", "couri.ttf", "courbi.ttf"),
    ("Consolas", "consola.ttf", "consolab.ttf", "consolai.ttf", "consolaz.ttf"),
];

pub const DEFAULT_FONT: &str = "Arial";

fn system_font_dir() -> PathBuf {
    std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("Fonts")
}

/// `Core\fonts` of the tree a development build was made from, or next to the exe, if there is one.
fn core_font_dir() -> Option<PathBuf> {
    let source = cfg!(feature = "dev").then(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf());
    let exe = std::env::current_exe().ok()?;
    source.iter().chain([&exe]).flat_map(|from| from.ancestors().skip(1).take(6)).map(|dir| dir.join("Core").join("fonts")).find(|dir| dir.is_dir())
}

/// Names for the font list: the Windows fonts present, then the ecosystem's fonts (development builds).
pub fn font_names() -> Vec<String> {
    let dir = system_font_dir();
    let mut names: Vec<String> =
        SYSTEM_FONTS.iter().filter(|(_, regular, ..)| dir.join(regular).is_file()).map(|(name, ..)| name.to_string()).collect();
    if let Some(core) = core_font_dir()
        && let Ok(entries) = std::fs::read_dir(core)
    {
        let mut more: Vec<String> = entries.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        more.sort();
        names.extend(more);
    }
    names
}

fn read_font(path: &Path) -> Option<FontArc> {
    FontArc::try_from_vec(std::fs::read(path).ok()?).ok()
}

fn load_font(name: &str) -> Option<FontSet> {
    if let Some((_, regular, bold, italic, bold_italic)) = SYSTEM_FONTS.iter().find(|font| font.0 == name) {
        let dir = system_font_dir();
        let get = |file: &str| if file.is_empty() { None } else { read_font(&dir.join(file)) };
        return Some(FontSet { regular: get(regular)?, bold: get(bold), italic: get(italic), bold_italic: get(bold_italic) });
    }
    let dir = core_font_dir()?.join(name);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf")))
        .collect();
    files.sort();
    let named = |wanted: &[&str], unwanted: &[&str]| {
        files
            .iter()
            .find(|p| {
                let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                wanted.iter().all(|part| name.contains(part)) && !unwanted.iter().any(|part| name.contains(part))
            })
            .and_then(|p| read_font(p))
    };
    let regular = named(&["regular"], &[]).or_else(|| files.first().and_then(|p| read_font(p)))?;
    Some(FontSet {
        regular,
        bold: named(&["bold"], &["italic", "semibold", "extrabold"]),
        italic: named(&["italic"], &["bold"]),
        bold_italic: named(&["bold", "italic"], &["semibold", "extrabold"]),
    })
}

/// Fonts are read once per process.
pub fn font(name: &str) -> Option<FontSet> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<FontSet>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut cache = cache.lock().ok()?;
    let key = if name.is_empty() { DEFAULT_FONT } else { name };
    if !cache.contains_key(key) {
        let loaded = load_font(key).or_else(|| load_font(DEFAULT_FONT));
        cache.insert(key.to_string(), loaded);
    }
    cache.get(key).cloned().flatten()
}

// ---------------------------------------------------------------- texts

/// A text laid out for a picture `picture_height` pixels tall.
pub struct LaidText {
    pub lines: Vec<(String, f32)>,
    pub font_px: f32,
    pub line_height: f32,
    /// The box with its padding (and the background, if any).
    pub width: f32,
    pub height: f32,
    pub padding: f32,
    font: Option<FontSet>,
}

/// Breaks the text into lines no wider than `max_width` pixels (by words; a too long word goes on its own line).
pub fn layout(item: &TextItem, max_width: f32, picture_height: f32) -> LaidText {
    let font_px = (item.size * picture_height).max(4.0);
    let padding = font_px * 0.3;
    let fonts = font(&item.font);
    let line_height = font_px * 1.18;
    let measure = |text: &str| -> f32 {
        let Some(set) = fonts.as_ref() else { return text.chars().count() as f32 * font_px * 0.55 };
        let (file, fake_bold, _) = set.pick(item.bold, item.italic);
        let scaled = file.as_scaled(PxScale::from(font_px));
        let mut width = 0.0;
        let mut previous = None;
        for c in text.chars() {
            let id = scaled.glyph_id(c);
            if let Some(prev) = previous {
                width += scaled.kern(prev, id);
            }
            width += scaled.h_advance(id);
            previous = Some(id);
        }
        width + if fake_bold { font_px * 0.04 } else { 0.0 }
    };
    let limit = (max_width - padding * 2.0).max(font_px);
    let mut lines = Vec::new();
    for paragraph in item.text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if !line.is_empty() && measure(&candidate) > limit {
                let width = measure(&line);
                lines.push((std::mem::take(&mut line), width));
                line = word.to_string();
            } else {
                line = candidate;
            }
        }
        let width = measure(&line);
        lines.push((line, width));
    }
    let widest = lines.iter().map(|(_, w)| *w).fold(0.0, f32::max);
    LaidText {
        width: widest + padding * 2.0,
        height: lines.len() as f32 * line_height + padding * 2.0,
        lines,
        font_px,
        line_height,
        padding,
        font: fonts,
    }
}

/// Draws a laid-out text with its top-left corner at (x, y).
pub fn draw_text(canvas: &mut RgbaImage, item: &TextItem, laid: &LaidText, x: f32, y: f32) {
    let Some(set) = laid.font.as_ref() else { return };
    let (file, fake_bold, fake_italic) = set.pick(item.bold, item.italic);
    let scaled = file.as_scaled(PxScale::from(laid.font_px));
    let effect_room = match item.effect {
        TextEffect::None => 0.0,
        TextEffect::Outline => laid.font_px * 0.09,
        TextEffect::Shadow => laid.font_px * 0.12,
    };
    let margin = (effect_room + laid.font_px * 0.3).ceil() as i32;
    let mask_w = (laid.width.ceil() as i32 + margin * 2).max(1) as usize;
    let mask_h = (laid.height.ceil() as i32 + margin * 2).max(1) as usize;
    let mut mask = vec![0.0f32; mask_w * mask_h];
    let bold_offset = if fake_bold { (laid.font_px * 0.045).max(1.0) } else { 0.0 };
    for (index, (line, line_width)) in laid.lines.iter().enumerate() {
        let inner = laid.width - laid.padding * 2.0;
        let start = match item.align {
            Align::Left => 0.0,
            Align::Center => (inner - line_width) / 2.0,
            Align::Right => inner - line_width,
        };
        let baseline = laid.padding + index as f32 * laid.line_height + (laid.line_height - scaled.height()) / 2.0 + scaled.ascent();
        let mut caret = laid.padding + start;
        let mut previous = None;
        for c in line.chars() {
            let id = scaled.glyph_id(c);
            if let Some(prev) = previous {
                caret += scaled.kern(prev, id);
            }
            let glyph = id.with_scale_and_position(PxScale::from(laid.font_px), ab_glyph::point(caret, baseline));
            caret += scaled.h_advance(id);
            previous = Some(id);
            let Some(outlined) = file.outline_glyph(glyph) else { continue };
            let bounds = outlined.px_bounds();
            let passes = if bold_offset > 0.0 { 3 } else { 1 };
            for pass in 0..passes {
                let shift = bold_offset * pass as f32 / 2.0;
                outlined.draw(|gx, gy, coverage| {
                    let py = bounds.min.y + gy as f32;
                    let slant = if fake_italic { (baseline - py) * 0.2 } else { 0.0 };
                    let px = bounds.min.x + gx as f32 + slant + shift;
                    let mx = px.round() as i32 + margin;
                    let my = py.round() as i32 + margin;
                    if mx >= 0 && my >= 0 && (mx as usize) < mask_w && (my as usize) < mask_h {
                        let cell = &mut mask[my as usize * mask_w + mx as usize];
                        *cell = cell.max(coverage);
                    }
                });
            }
        }
        if item.strike {
            let thickness = (laid.font_px * 0.06).max(1.0);
            let center = baseline - laid.font_px * 0.3;
            for my in ((center - thickness / 2.0).round() as i32)..((center + thickness / 2.0).round() as i32) {
                for mx in ((laid.padding + start).round() as i32)..((laid.padding + start + line_width).round() as i32) {
                    let (mx, my) = (mx + margin, my + margin);
                    if mx >= 0 && my >= 0 && (mx as usize) < mask_w && (my as usize) < mask_h {
                        mask[my as usize * mask_w + mx as usize] = 1.0;
                    }
                }
            }
        }
    }
    let origin_x = x.round() as i32 - margin;
    let origin_y = y.round() as i32 - margin;
    if let Some(color) = item.background {
        let radius = laid.font_px * 0.25;
        fill_rounded(canvas, x, y, laid.width, laid.height, radius, color);
    }
    match item.effect {
        TextEffect::None => {}
        TextEffect::Outline => {
            let outline = dilate(&mask, mask_w, mask_h, effect_room);
            paint_mask(canvas, &outline, mask_w, mask_h, origin_x, origin_y, item.effect_color);
        }
        TextEffect::Shadow => {
            let blurred = box_blur(&mask, mask_w, mask_h, (effect_room * 0.5).max(1.0) as usize);
            let shift = effect_room.round() as i32;
            let mut color = item.effect_color;
            color[3] = (color[3] as f32 * 0.7) as u8;
            paint_mask(canvas, &blurred, mask_w, mask_h, origin_x + shift, origin_y + shift, color);
        }
    }
    paint_mask(canvas, &mask, mask_w, mask_h, origin_x, origin_y, item.color);
}

fn dilate(mask: &[f32], width: usize, height: usize, radius: f32) -> Vec<f32> {
    let r = radius.ceil() as i32;
    let offsets: Vec<(i32, i32, f32)> = (-r..=r)
        .flat_map(|dy| (-r..=r).map(move |dx| (dx, dy)))
        .filter_map(|(dx, dy)| {
            let distance = ((dx * dx + dy * dy) as f32).sqrt();
            (distance <= radius + 0.5).then_some((dx, dy, (radius + 0.5 - distance).clamp(0.0, 1.0)))
        })
        .collect();
    let mut out = vec![0.0f32; mask.len()];
    for y in 0..height as i32 {
        for x in 0..width as i32 {
            let mut best = 0.0f32;
            for &(dx, dy, weight) in &offsets {
                let (sx, sy) = (x + dx, y + dy);
                if sx >= 0 && sy >= 0 && (sx as usize) < width && (sy as usize) < height {
                    best = best.max(mask[sy as usize * width + sx as usize] * weight);
                    if best >= 1.0 {
                        break;
                    }
                }
            }
            out[y as usize * width + x as usize] = best;
        }
    }
    out
}

fn box_blur(mask: &[f32], width: usize, height: usize, radius: usize) -> Vec<f32> {
    let mut horizontal = vec![0.0f32; mask.len()];
    for y in 0..height {
        for x in 0..width {
            let (a, b) = (x.saturating_sub(radius), (x + radius).min(width - 1));
            let sum: f32 = mask[y * width + a..=y * width + b].iter().sum();
            horizontal[y * width + x] = sum / (b - a + 1) as f32;
        }
    }
    let mut out = vec![0.0f32; mask.len()];
    for y in 0..height {
        let (a, b) = (y.saturating_sub(radius), (y + radius).min(height - 1));
        for x in 0..width {
            let sum: f32 = (a..=b).map(|yy| horizontal[yy * width + x]).sum();
            out[y * width + x] = sum / (b - a + 1) as f32;
        }
    }
    out
}

fn paint_mask(canvas: &mut RgbaImage, mask: &[f32], width: usize, height: usize, x: i32, y: i32, color: [u8; 4]) {
    let (cw, ch) = (canvas.width() as i32, canvas.height() as i32);
    for my in 0..height as i32 {
        let ty = y + my;
        if ty < 0 || ty >= ch {
            continue;
        }
        for mx in 0..width as i32 {
            let tx = x + mx;
            if tx < 0 || tx >= cw {
                continue;
            }
            let coverage = mask[my as usize * width + mx as usize];
            if coverage <= 0.0 {
                continue;
            }
            blend(canvas.get_pixel_mut(tx as u32, ty as u32), color, coverage);
        }
    }
}

fn blend(pixel: &mut image::Rgba<u8>, color: [u8; 4], coverage: f32) {
    let sa = color[3] as f32 / 255.0 * coverage.clamp(0.0, 1.0);
    let da = pixel[3] as f32 / 255.0;
    let oa = sa + da * (1.0 - sa);
    if oa <= 0.0 {
        return;
    }
    for c in 0..3 {
        let value = (color[c] as f32 * sa + pixel[c] as f32 * da * (1.0 - sa)) / oa;
        pixel[c] = value.round().clamp(0.0, 255.0) as u8;
    }
    pixel[3] = (oa * 255.0).round() as u8;
}

pub fn fill_rounded(canvas: &mut RgbaImage, x: f32, y: f32, width: f32, height: f32, radius: f32, color: [u8; 4]) {
    let (cw, ch) = (canvas.width() as f32, canvas.height() as f32);
    let radius = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    let x0 = x.max(0.0).floor() as u32;
    let y0 = y.max(0.0).floor() as u32;
    let x1 = (x + width).min(cw).ceil() as u32;
    let y1 = (y + height).min(ch).ceil() as u32;
    for py in y0..y1 {
        for px in x0..x1 {
            let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
            // Signed distance to the rounded rectangle, for a soft edge.
            let qx = (cx - (x + width / 2.0)).abs() - (width / 2.0 - radius);
            let qy = (cy - (y + height / 2.0)).abs() - (height / 2.0 - radius);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
            let coverage = (0.5 - outside).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend(canvas.get_pixel_mut(px, py), color, coverage);
            }
        }
    }
}

/// Paints the whole canvas with a color (margins for texts outside the picture).
pub fn fill(canvas: &mut RgbaImage, color: [u8; 4]) {
    for pixel in canvas.pixels_mut() {
        pixel.0 = color;
    }
}

pub fn shared_fonts() -> Arc<Vec<String>> {
    static NAMES: OnceLock<Arc<Vec<String>>> = OnceLock::new();
    NAMES.get_or_init(|| Arc::new(font_names())).clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::doc::StrokeMode;
    use image::Rgba;

    #[test]
    fn a_brush_stroke_paints_and_the_eraser_removes_only_the_drawing() {
        let mut picture = RgbaImage::from_pixel(100, 100, Rgba([10, 20, 30, 255]));
        let brush = Stroke { mode: StrokeMode::Brush, color: [255, 0, 0, 255], width: 0.1, opacity: 1.0, points: vec![[0.1, 0.5], [0.9, 0.5]] };
        let mut erased = picture.clone();
        draw_strokes(&mut picture, std::slice::from_ref(&brush));
        assert_eq!(picture.get_pixel(50, 50).0, [255, 0, 0, 255]);
        assert_eq!(picture.get_pixel(50, 10).0, [10, 20, 30, 255]);
        let eraser = Stroke { mode: StrokeMode::Eraser, width: 0.3, opacity: 1.0, points: vec![[0.0, 0.5], [1.0, 0.5]], ..Stroke::default() };
        draw_strokes(&mut erased, &[brush, eraser]);
        assert_eq!(erased.get_pixel(50, 50).0, [10, 20, 30, 255], "eraser shows the picture again");
    }

    #[test]
    fn a_marker_stroke_crossing_itself_keeps_one_shade() {
        let mut picture = RgbaImage::from_pixel(100, 100, Rgba([255, 255, 255, 255]));
        let marker = Stroke {
            mode: StrokeMode::Marker,
            color: [0, 0, 255, 255],
            width: 0.08,
            opacity: 0.5,
            points: vec![[0.1, 0.5], [0.9, 0.5], [0.5, 0.1], [0.5, 0.9]],
        };
        draw_strokes(&mut picture, &[marker]);
        let crossing = picture.get_pixel(50, 50).0;
        let single = picture.get_pixel(20, 50).0;
        assert!((crossing[0] as i32 - single[0] as i32).abs() <= 2, "{crossing:?} vs {single:?}");
        assert!(single[0] < 200 && single[2] == 255);
    }

    #[test]
    fn text_wraps_to_the_box_and_draws_its_color() {
        if font(DEFAULT_FONT).is_none() {
            return; // No Windows fonts in this environment.
        }
        let item = TextItem { text: "Очень длинная подпись для проверки переноса".into(), size: 0.1, effect: TextEffect::None, ..TextItem::default() };
        let laid = layout(&item, 300.0, 400.0);
        assert!(laid.lines.len() >= 2, "wrapped into {} lines", laid.lines.len());
        assert!(laid.width <= 300.0 + 1.0);
        let mut canvas = RgbaImage::from_pixel(320, 400, Rgba([0, 0, 0, 255]));
        draw_text(&mut canvas, &item, &laid, 10.0, 10.0);
        assert!(canvas.pixels().any(|p| p.0 == [255, 255, 255, 255]), "white letters appear");
    }
}
