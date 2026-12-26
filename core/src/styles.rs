//! The shared look from `styles.ini` → the `Theme` global.
//! The copy of the file made by «Обновить копию» (`core/styles.ini`) is built into the exe and applied at start;
//! development builds also read `Core\tests\styles.ini` and apply its changes while running.
//! A key removed from the file goes back to the default of core/ui/theme.slint.
//!
//! Two fixed looks: `light.bg` … `light.scrim` with `accent_light` / `accent_light_text`, and `dark.*` with
//! `accent_dark` / `accent_dark_text`. (The colors of Collecta's space are Collecta's own: its theme.ini.)

use super::config;

#[path = "style_values.rs"]
mod style_values;
pub use style_values::Styles;

/// The copy made together with the rest of `core\`.
pub const BUILT_IN: &str = include_str!("../styles.ini");
