//! Shared code of the Silentium apps. Each app builds from its own copy in `<App>\public\core\`
//! (`#[path = "../core/src/mod.rs"] mod silentium;`). It expects the app's main .slint file to export
//! `Theme`, `Palette` and `Accent` from core/ui.
//!
//! - `config` — reading `.ini` files and noticing when they change; where the development files are.
//! - `styles` — the shared look from `styles.ini` → `Theme`.
//! - `fonts` — registering the font files.
//! - `window` — our own window: rounded corners, remembering the monitor and position.
//! - `theme_switch` — a new theme (dark/light, another set) spreads like a liquid.
//! - `theme_sets` — theme sets of the installed apps and which one is chosen.
//! - `cosmos` — the procedural space of filler tiles.
//! - `text` — texts for the windows: paths with break hints.
//! - `watch` — noticing changed files without polling.
//! - `user_theme` — where the user's theme lives and how it is written.
//! - `errors` — writing down what went wrong inside the app.
//! - `manifest` — `silentium.toml`, who the app is; `registration` — the app in Windows; `install_self` — the app
//!   puts itself in `Programs\Silentium` (call `install_self::on_start` first thing in `main`).

#![allow(dead_code)]

// Cargo.toml: serde with derive, toml, windows Win32_Storage_FileSystem, Win32_System_Threading,
// Win32_System_Com, Win32_System_Registry, Win32_UI_Shell and Win32_UI_WindowsAndMessaging.
pub mod apps;
pub mod config;
pub mod cosmos;
pub mod file_dialog;
pub mod errors;
pub mod files;
pub mod fonts;
pub mod install_self;
pub mod manifest;
pub mod registration;
pub mod styles;
pub mod text;
pub mod theme_sets;
pub mod theme_switch;
pub mod user_theme;
pub mod watch;
pub mod window;
