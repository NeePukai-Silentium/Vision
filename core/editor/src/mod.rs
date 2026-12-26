#![allow(dead_code)]

//! The shared photo and video editor (`Редактор.md`).
//! Cargo.toml: image (the formats the app reads), serde with derive, serde_json, rayon, tiny-skia, ab_glyph,
//! fast_image_resize, img-parts, webp (default-features = false), windows with Win32_UI_Shell.
//! Tests use the fonts of Windows (`C:\Windows\Fonts`).

pub mod adjust;
pub mod doc;
pub mod geometry;
pub mod output;
pub mod presets;
pub mod raster;
pub mod render;
pub mod save;
pub mod timeline;
