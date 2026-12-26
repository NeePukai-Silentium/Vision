//! The order of the edits, the same for the preview and the saved file:
//! frame (turn, flip, straighten, crop) → color → strokes → margins and texts → output size.

use image::RgbaImage;

use super::doc::{Anchor, EditDoc, TextItem};
use super::{adjust, geometry, output, raster};

/// Where things ended up on the canvas, in canvas pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub canvas: (u32, u32),
    /// The picture inside the canvas: x, y, width, height.
    pub picture: [f32; 4],
    /// Every text's box: x, y, width, height (same order as `EditDoc::texts`).
    pub texts: Vec<[f32; 4]>,
}

impl Layout {
    /// The same layout as fractions of the canvas (for overlays in the window).
    pub fn fractions(&self) -> (Vec<f32>, Vec<[f32; 4]>) {
        let (w, h) = (self.canvas.0 as f32, self.canvas.1 as f32);
        let rel = |r: &[f32; 4]| [r[0] / w, r[1] / h, r[2] / w, r[3] / h];
        (rel(&self.picture).to_vec(), self.texts.iter().map(rel).collect())
    }
}

/// Margin from the picture's edges for texts at the nine points: 4 % of the shorter side.
fn edge_margin(width: f32, height: f32) -> f32 {
    width.min(height) * 0.04
}

/// Gap between a picture and the texts outside it, and between such texts.
fn outside_gap(width: f32, height: f32) -> f32 {
    width.min(height) * 0.03
}

fn box_width(item: &TextItem, picture_width: f32, picture_height: f32) -> f32 {
    match item.anchor {
        // A side text gets as much as a third of the picture's height-matched width.
        Anchor::Left | Anchor::Right => (item.width * picture_width).min(picture_height * 0.8).max(picture_width * 0.15),
        _ => item.width * picture_width,
    }
}

/// Places the texts around and on a picture of `width × height`.
pub fn layout(doc: &EditDoc, width: u32, height: u32) -> (Layout, Vec<raster::LaidText>) {
    let (w, h) = (width as f32, height as f32);
    let laid: Vec<raster::LaidText> =
        doc.texts.iter().map(|item| raster::layout(item, box_width(item, w, h), h)).collect();
    let gap = outside_gap(w, h);
    let sum = |anchor: Anchor, along: fn(&raster::LaidText) -> f32| -> f32 {
        let items: Vec<f32> = doc.texts.iter().zip(&laid).filter(|(item, _)| item.anchor == anchor).map(|(_, l)| along(l)).collect();
        if items.is_empty() { 0.0 } else { items.iter().sum::<f32>() + gap * (items.len() as f32 + 1.0) }
    };
    let top = sum(Anchor::Above, |l| l.height).ceil();
    let bottom = sum(Anchor::Below, |l| l.height).ceil();
    let side = |anchor: Anchor| -> f32 {
        let widest = doc.texts.iter().zip(&laid).filter(|(item, _)| item.anchor == anchor).map(|(_, l)| l.width).fold(0.0, f32::max);
        if widest > 0.0 { (widest + gap * 2.0).ceil() } else { 0.0 }
    };
    let (left, right) = (side(Anchor::Left), side(Anchor::Right));
    let canvas = ((w + left + right) as u32, (h + top + bottom) as u32);
    let picture = [left, top, w, h];
    let margin = edge_margin(w, h);
    let mut cursor_above = gap;
    let mut cursor_below = top + h + gap;
    let mut cursor_left = top + gap;
    let mut cursor_right = top + gap;
    let mut boxes = Vec::with_capacity(laid.len());
    for (item, l) in doc.texts.iter().zip(&laid) {
        let (bw, bh) = (l.width, l.height);
        let rect = match item.anchor {
            Anchor::Point(point) => {
                let (column, row) = ((point % 3) as f32, (point.min(8) / 3) as f32);
                let x = left + margin + (w - margin * 2.0 - bw) * column / 2.0;
                let y = top + margin + (h - margin * 2.0 - bh) * row / 2.0;
                [x, y, bw, bh]
            }
            Anchor::Free(fx, fy) => [left + fx * w - bw / 2.0, top + fy * h - bh / 2.0, bw, bh],
            Anchor::Above => {
                let rect = [left + (w - bw) / 2.0, cursor_above, bw, bh];
                cursor_above += bh + gap;
                rect
            }
            Anchor::Below => {
                let rect = [left + (w - bw) / 2.0, cursor_below, bw, bh];
                cursor_below += bh + gap;
                rect
            }
            Anchor::Left => {
                let rect = [left - gap - bw, cursor_left, bw, bh];
                cursor_left += bh + gap;
                rect
            }
            Anchor::Right => {
                let rect = [left + w + gap, cursor_right, bw, bh];
                cursor_right += bh + gap;
                rect
            }
        };
        boxes.push(rect);
    }
    (Layout { canvas, picture, texts: boxes }, laid)
}

/// What the edits make of `source`, in its own resolution. `with_crop` false — the whole frame (crop tool).
/// `with_output` — also scale to the chosen output size (only for saving and the comparison).
pub fn render(doc: &EditDoc, source: &RgbaImage, with_crop: bool, with_output: bool) -> (RgbaImage, Layout) {
    let mut picture = geometry::apply(doc, source, with_crop);
    adjust::apply(&adjust::ColorPlan::new(doc), &mut picture);
    raster::draw_strokes(&mut picture, &doc.strokes);
    let (width, height) = picture.dimensions();
    let (layout, laid) = layout(doc, width, height);
    let mut canvas = if layout.canvas == (width, height) {
        picture
    } else {
        let mut canvas = RgbaImage::new(layout.canvas.0, layout.canvas.1);
        raster::fill(&mut canvas, doc.pad_color);
        image::imageops::replace(&mut canvas, &picture, layout.picture[0] as i64, layout.picture[1] as i64);
        canvas
    };
    for ((item, laid), rect) in doc.texts.iter().zip(&laid).zip(&layout.texts) {
        if !item.text.trim().is_empty() {
            raster::draw_text(&mut canvas, item, laid, rect[0], rect[1]);
        }
    }
    if with_output && !doc.output.is_original() && (doc.output.width, doc.output.height) != canvas.dimensions() {
        canvas = output::resize(&canvas, doc.output.width, doc.output.height);
    }
    (canvas, layout)
}

/// Size of the canvas the edits give for a source of `width × height`, before the output size.
pub fn canvas_size(doc: &EditDoc, width: u32, height: u32) -> (u32, u32) {
    let (w, h) = geometry::cropped_size(doc, width, height);
    layout(doc, w, h).0.canvas
}

/// The size of the saved file.
pub fn final_size(doc: &EditDoc, width: u32, height: u32) -> (u32, u32) {
    if doc.output.is_original() { canvas_size(doc, width, height) } else { (doc.output.width, doc.output.height) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::doc::TextEffect;
    use image::Rgba;

    #[test]
    fn text_above_and_below_grows_the_canvas_by_its_height() {
        let source = RgbaImage::from_pixel(400, 300, Rgba([0, 128, 0, 255]));
        let mut doc = EditDoc::new();
        doc.texts.push(TextItem { text: "Сверху".into(), anchor: Anchor::Above, effect: TextEffect::None, color: [0, 0, 0, 255], ..TextItem::default() });
        doc.texts.push(TextItem { text: "Снизу".into(), anchor: Anchor::Below, effect: TextEffect::None, color: [0, 0, 0, 255], ..TextItem::default() });
        let (canvas, layout) = render(&doc, &source, true, false);
        assert_eq!(canvas.width(), 400);
        assert!(canvas.height() > 300 + 40, "canvas {}", canvas.height());
        let [_, top, _, h] = layout.picture;
        assert_eq!(h, 300.0);
        // The picture stays untouched in the middle; the margins are white.
        assert_eq!(canvas.get_pixel(200, top as u32 + 150).0, [0, 128, 0, 255]);
        assert_eq!(canvas.get_pixel(2, 2).0, [255, 255, 255, 255]);
        assert!(layout.texts[0][1] + layout.texts[0][3] <= top);
        assert!(layout.texts[1][1] >= top + h);
    }

    #[test]
    fn nine_points_put_the_text_in_the_corners_and_the_center() {
        let mut doc = EditDoc::new();
        for point in [0, 4, 8] {
            doc.texts.push(TextItem { text: "x".into(), anchor: Anchor::Point(point), ..TextItem::default() });
        }
        let (layout, _) = layout(&doc, 1000, 800);
        assert_eq!(layout.canvas, (1000, 800));
        let [x0, y0, ..] = layout.texts[0];
        let [x4, y4, w4, h4] = layout.texts[1];
        let [x8, y8, w8, h8] = layout.texts[2];
        assert!((x0 - 32.0).abs() < 0.5 && (y0 - 32.0).abs() < 0.5);
        assert!(((x4 + w4 / 2.0) - 500.0).abs() < 0.5 && ((y4 + h4 / 2.0) - 400.0).abs() < 0.5);
        assert!(((x8 + w8) - 968.0).abs() < 0.5 && ((y8 + h8) - 768.0).abs() < 0.5);
    }

    #[test]
    fn output_size_is_applied_last() {
        let source = RgbaImage::from_pixel(1920, 1080, Rgba([9, 9, 9, 255]));
        let mut doc = EditDoc::new();
        doc.output.width = 1280;
        doc.output.height = 720;
        let (canvas, _) = render(&doc, &source, true, true);
        assert_eq!(canvas.dimensions(), (1280, 720));
        assert_eq!(final_size(&doc, 1920, 1080), (1280, 720));
        let (preview, _) = render(&doc, &source, true, false);
        assert_eq!(preview.dimensions(), (1920, 1080));
    }
}
