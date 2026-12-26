//! Filters: sets of the same values as the color sliders plus a toning color. Names and values live only here,
//! so they are easy to adjust. No LUT files: no foreign licenses and no extra weight.

use super::doc::Adjust;

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub adjust: Adjust,
    /// Toning: the picture's brightness painted in this color, mixed in by `toning`.
    pub tone: [f32; 3],
    pub toning: f32,
}

const fn adjust(exposure: f32, contrast: f32, saturation: f32, warmth: f32, tint: f32, highlights: f32, shadows: f32, vignette: f32) -> Adjust {
    Adjust {
        exposure,
        brightness: 0.0,
        contrast,
        highlights,
        shadows,
        saturation,
        vibrance: 0.0,
        warmth,
        tint,
        sharpness: 0.0,
        vignette,
    }
}

pub const PRESETS: &[Preset] = &[
    Preset { id: "", name: "Оригинал", adjust: adjust(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0), tone: [0.0; 3], toning: 0.0 },
    Preset { id: "vivid", name: "Яркий", adjust: adjust(0.05, 0.25, 0.35, 0.05, 0.0, -0.1, 0.1, 0.0), tone: [0.0; 3], toning: 0.0 },
    Preset { id: "warm", name: "Тёплый", adjust: adjust(0.0, 0.08, 0.1, 0.45, 0.05, 0.0, 0.05, 0.0), tone: [0.0; 3], toning: 0.0 },
    Preset { id: "cool", name: "Холодный", adjust: adjust(0.0, 0.08, 0.0, -0.45, -0.05, 0.0, 0.0, 0.0), tone: [0.0; 3], toning: 0.0 },
    Preset { id: "soft", name: "Мягкий", adjust: adjust(0.05, -0.3, -0.1, 0.1, 0.0, -0.3, 0.3, 0.0), tone: [0.0; 3], toning: 0.0 },
    Preset { id: "mono", name: "Ч/Б", adjust: adjust(0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0), tone: [0.0; 3], toning: 0.0 },
    Preset { id: "mono-contrast", name: "Ч/Б контраст", adjust: adjust(0.0, 0.5, -1.0, 0.0, 0.0, -0.2, -0.2, -0.2), tone: [0.0; 3], toning: 0.0 },
    Preset { id: "sepia", name: "Сепия", adjust: adjust(0.0, 0.05, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0), tone: [1.0, 0.82, 0.6], toning: 0.85 },
    Preset { id: "vintage", name: "Винтаж", adjust: adjust(0.0, -0.15, -0.3, 0.3, 0.1, -0.2, 0.25, -0.35), tone: [1.0, 0.9, 0.75], toning: 0.25 },
    Preset { id: "cinema", name: "Кино", adjust: adjust(0.0, 0.2, 0.1, 0.0, 0.0, -0.15, 0.1, -0.2), tone: [0.0; 3], toning: 0.0 },
    Preset { id: "noir", name: "Нуар", adjust: adjust(-0.1, 0.7, -1.0, 0.0, 0.0, -0.3, -0.4, -0.5), tone: [0.0; 3], toning: 0.0 },
    Preset { id: "pastel", name: "Пастель", adjust: adjust(0.15, -0.35, -0.35, 0.1, 0.05, -0.2, 0.35, 0.0), tone: [0.0; 3], toning: 0.0 },
];

pub fn find(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.id == id && !id.is_empty())
}

/// "Кино" splits the tones: teal shadows, orange highlights. Done in `adjust.rs` by the id.
pub fn split_toning(id: &str) -> bool {
    id == "cinema"
}
