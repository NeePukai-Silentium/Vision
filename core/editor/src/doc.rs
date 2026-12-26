//! The whole edit as data. Nothing here depends on the picture's resolution: positions and sizes are fractions
//! of the frame, so one `EditDoc` gives the preview (a small copy), the saved file and every frame of a video.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditDoc {
    /// Quarter turns clockwise.
    pub turns: u8,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    /// Straightening, degrees (−45…45). The frame shrinks so no empty corners show.
    pub straighten: f32,
    /// Left, top, right, bottom as fractions of the turned and straightened frame.
    pub crop: Option<[f32; 4]>,
    pub adjust: Adjust,
    /// A filter from `presets.rs` and how strongly it applies (0…1).
    pub preset: String,
    pub strength: f32,
    pub strokes: Vec<Stroke>,
    pub texts: Vec<TextItem>,
    /// Color of the margins a text outside the picture adds.
    pub pad_color: [u8; 4],
    /// Size of the saved picture; 0 × 0 keeps the size the edits give.
    pub output: OutputSize,
}

/// Every value −1…1, 0 — unchanged (sharpness 0…1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Adjust {
    pub exposure: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub saturation: f32,
    pub vibrance: f32,
    pub warmth: f32,
    pub tint: f32,
    pub sharpness: f32,
    pub vignette: f32,
}

impl Adjust {
    pub fn is_neutral(&self) -> bool {
        *self == Adjust::default()
    }

    pub fn get(&self, field: AdjustField) -> f32 {
        match field {
            AdjustField::Exposure => self.exposure,
            AdjustField::Brightness => self.brightness,
            AdjustField::Contrast => self.contrast,
            AdjustField::Highlights => self.highlights,
            AdjustField::Shadows => self.shadows,
            AdjustField::Saturation => self.saturation,
            AdjustField::Vibrance => self.vibrance,
            AdjustField::Warmth => self.warmth,
            AdjustField::Tint => self.tint,
            AdjustField::Sharpness => self.sharpness,
            AdjustField::Vignette => self.vignette,
        }
    }

    pub fn set(&mut self, field: AdjustField, value: f32) {
        let value = if field == AdjustField::Sharpness { value.clamp(0.0, 1.0) } else { value.clamp(-1.0, 1.0) };
        match field {
            AdjustField::Exposure => self.exposure = value,
            AdjustField::Brightness => self.brightness = value,
            AdjustField::Contrast => self.contrast = value,
            AdjustField::Highlights => self.highlights = value,
            AdjustField::Shadows => self.shadows = value,
            AdjustField::Saturation => self.saturation = value,
            AdjustField::Vibrance => self.vibrance = value,
            AdjustField::Warmth => self.warmth = value,
            AdjustField::Tint => self.tint = value,
            AdjustField::Sharpness => self.sharpness = value,
            AdjustField::Vignette => self.vignette = value,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdjustField {
    Exposure,
    Brightness,
    Contrast,
    Highlights,
    Shadows,
    Saturation,
    Vibrance,
    Warmth,
    Tint,
    Sharpness,
    Vignette,
}

impl AdjustField {
    pub const ALL: [AdjustField; 11] = [
        AdjustField::Exposure,
        AdjustField::Brightness,
        AdjustField::Contrast,
        AdjustField::Highlights,
        AdjustField::Shadows,
        AdjustField::Saturation,
        AdjustField::Vibrance,
        AdjustField::Warmth,
        AdjustField::Tint,
        AdjustField::Sharpness,
        AdjustField::Vignette,
    ];

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StrokeMode {
    #[default]
    Brush,
    /// Half see-through; where one stroke crosses itself it does not get darker.
    Marker,
    /// Removes only what was drawn, never the picture.
    Eraser,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stroke {
    pub mode: StrokeMode,
    pub color: [u8; 4],
    /// Thickness as a fraction of the picture's shorter side.
    pub width: f32,
    pub opacity: f32,
    /// Points as fractions of the picture (after the crop, before the margins).
    pub points: Vec<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextEffect {
    #[default]
    None,
    Outline,
    Shadow,
}

/// Where a text stands.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Anchor {
    /// One of the nine points of the picture: 0 top-left … 4 center … 8 bottom-right.
    Point(u8),
    /// Wherever it was dragged: the center of the text as fractions of the picture.
    Free(f32, f32),
    /// Outside the picture: the canvas grows by the text's height (width) with margins.
    Above,
    Below,
    Left,
    Right,
}

impl Default for Anchor {
    fn default() -> Self {
        Anchor::Point(7)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextItem {
    pub text: String,
    /// A font name from `raster::fonts()`.
    pub font: String,
    /// Height of one line as a fraction of the picture's height.
    pub size: f32,
    pub color: [u8; 4],
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub align: Align,
    /// Width of the text box as a fraction of the picture's width; the text wraps by words.
    pub width: f32,
    /// Background under the text, `None` — none.
    pub background: Option<[u8; 4]>,
    pub effect: TextEffect,
    pub effect_color: [u8; 4],
    pub anchor: Anchor,
}

impl Default for TextItem {
    fn default() -> Self {
        TextItem {
            text: String::new(),
            font: String::new(),
            size: 0.08,
            color: [255, 255, 255, 255],
            bold: true,
            italic: false,
            strike: false,
            align: Align::Center,
            width: 0.9,
            background: None,
            effect: TextEffect::Outline,
            effect_color: [0, 0, 0, 255],
            anchor: Anchor::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputSize {
    pub width: u32,
    pub height: u32,
}

impl OutputSize {
    pub fn is_original(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

impl EditDoc {
    pub fn new() -> Self {
        EditDoc { strength: 1.0, pad_color: [255, 255, 255, 255], ..EditDoc::default() }
    }

    /// Nothing changes the pixels: saving would only re-encode.
    pub fn is_identity(&self) -> bool {
        let base = EditDoc { output: self.output, pad_color: self.pad_color, strength: self.strength, ..EditDoc::default() };
        *self == base && self.output.is_original()
    }

    /// Only the size or nothing at all differs: the color and drawing passes can be skipped.
    pub fn has_pixel_edits(&self) -> bool {
        !self.adjust.is_neutral() || (!self.preset.is_empty() && self.strength > 0.0) || !self.strokes.is_empty()
    }
}

/// Undo and redo: whole documents. A gesture (a slider drag, a stroke) is one step: the window commits it once.
#[derive(Default)]
pub struct History {
    pub current: EditDoc,
    undo: Vec<EditDoc>,
    redo: Vec<EditDoc>,
    /// The document as last saved, to know whether closing loses anything.
    saved: EditDoc,
}

impl History {
    pub fn new(doc: EditDoc) -> Self {
        History { current: doc.clone(), undo: Vec::new(), redo: Vec::new(), saved: doc }
    }

    pub fn replace(&mut self, next: EditDoc) {
        if next != self.current {
            self.undo.push(std::mem::replace(&mut self.current, next));
            self.redo.clear();
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
        }
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(previous) => {
                self.redo.push(std::mem::replace(&mut self.current, previous));
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some(next) => {
                self.undo.push(std::mem::replace(&mut self.current, next));
                true
            }
            None => false,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.current.clone();
    }

    pub fn unsaved(&self) -> bool {
        self.current != self.saved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_steps_back_and_forth_and_survives_serialization() {
        let mut history = History::new(EditDoc::new());
        let mut edit = EditDoc::new();
        edit.turns = 1;
        edit.adjust.exposure = 0.4;
        edit.crop = Some([0.0, 0.1, 0.9, 1.0]);
        edit.texts.push(TextItem { text: "Привет".into(), anchor: Anchor::Above, ..TextItem::default() });
        history.replace(edit.clone());
        assert!(history.unsaved());
        assert!(history.undo());
        assert_eq!(history.current, EditDoc::new());
        assert!(history.redo());
        assert_eq!(history.current, edit);
        assert!(!history.redo());
        let json = serde_json::to_string(&edit).unwrap();
        assert_eq!(serde_json::from_str::<EditDoc>(&json).unwrap(), edit);
        history.mark_saved();
        assert!(!history.unsaved());
    }

    #[test]
    fn identity_ignores_settings_that_do_not_touch_pixels() {
        assert!(EditDoc::new().is_identity());
        let mut doc = EditDoc::new();
        doc.output = OutputSize { width: 100, height: 50 };
        assert!(!doc.is_identity());
    }
}
