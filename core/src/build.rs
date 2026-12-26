//! Helpers for the app's `build.rs`: `#[path = "core/src/build.rs"] mod core_build;`.

use std::fmt::Write;
use std::path::Path;

/// Builds the font of `core/fonts/<Name>/` into the exe: writes `built_in_font.rs` for core/src/fonts.rs.
/// The copy script puts only the chosen font there.
pub fn embed_font(core: &Path) {
    let fonts = core.join("fonts");
    println!("cargo:rerun-if-changed={}", fonts.display());
    let mut name = String::new();
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&fonts) {
        let mut dirs: Vec<_> = entries.filter_map(|entry| entry.ok().map(|entry| entry.path())).filter(|p| p.is_dir()).collect();
        dirs.sort();
        if let Some(dir) = dirs.first() {
            name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if let Ok(entries) = std::fs::read_dir(dir) {
                files = entries
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_lowercase().as_str(), "ttf" | "otf")))
                    .collect();
                files.sort();
            }
        }
    }
    let mut code = format!("/// Folder name of the built-in font.\npub const BUILT_IN_FONT: &str = {name:?};\n");
    code += "const BUILT_IN_FONT_FILES: &[&[u8]] = &[\n";
    for file in &files {
        let path = std::fs::canonicalize(file).unwrap_or(file.clone());
        let _ = writeln!(code, "    include_bytes!({:?}),", path.display().to_string());
    }
    code += "];\n";
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("built_in_font.rs");
    std::fs::write(out, code).unwrap();
}
