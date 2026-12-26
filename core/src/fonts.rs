//! Font files → family names Slint can draw with.
//! The font chosen when the copy of `core\` was made is built into the exe (see `build.rs`, `embed_font`).
//! Development builds also find any other font of `Core\fonts\<Name>\` on demand, so the font can be
//! switched in `styles.ini` while the window is open.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use slint::fontique_012::fontique;

include!(concat!(env!("OUT_DIR"), "/built_in_font.rs"));

#[derive(Default)]
pub struct Fonts {
    /// Folder name → family name inside the files.
    known: HashMap<String, String>,
}

impl Fonts {
    /// Family name of the font in folder `name`, registering its files the first time.
    pub fn family(&mut self, name: &str) -> Option<String> {
        // The built-in font needs no disk.
        let dir = if name == BUILT_IN_FONT { None } else { super::config::dev_file(r"..\..\..\Core\fonts") };
        self.family_from_dir(name, dir.as_deref())
    }

    pub fn family_from_dir(&mut self, name: &str, dir: Option<&std::path::Path>) -> Option<String> {
        if let Some(family) = self.known.get(name) {
            return Some(family.clone());
        }
        let files: Vec<Vec<u8>> =
            if name == BUILT_IN_FONT { BUILT_IN_FONT_FILES.iter().map(|bytes| bytes.to_vec()).collect() } else { font_files(dir?, name) };
        let mut collection = slint::fontique_012::shared_collection();
        let mut family = None;
        for bytes in files {
            let registered = collection.register_fonts(fontique::Blob::new(Arc::new(bytes)), None);
            if let Some((id, _)) = registered.first() {
                family = family.or_else(|| collection.family_name(*id).map(str::to_string));
            }
        }
        let family = family?;
        self.known.insert(name.to_string(), family.clone());
        Some(family)
    }
}

fn font_files(dir: &std::path::Path, name: &str) -> Vec<Vec<u8>> {
    let Ok(entries) = std::fs::read_dir(dir.join(name)) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_lowercase().as_str(), "ttf" | "otf")))
        .collect();
    paths.sort();
    paths.iter().filter_map(|path| std::fs::read(path).ok()).collect()
}
