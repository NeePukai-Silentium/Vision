//! Embed a multi-size ICO as Windows RT_ICON and RT_GROUP_ICON resources, and the app's manifest as RCDATA `SILENTIUM`.
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[allow(dead_code)]
pub fn embed(path: &Path) {
    embed_app(Some(path), None);
}

/// The app's icon (when it has one) and its `silentium.toml` as the RCDATA resource `SILENTIUM`: the launcher reads
/// it from an exe dropped on its window without starting the exe.
pub fn embed_app(icon: Option<&Path>, manifest: Option<&Path>) {
    for path in icon.iter().chain(manifest.iter()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // A .res file starts with an empty, ordinal-zero resource.
    let mut res = Vec::new();
    append(&mut res, 0, Name::Id(0), &[]);
    if let Some(path) = icon {
        let ico = fs::read(path).expect("read application icon");
        assert_eq!(&ico[..4], &[0, 0, 1, 0], "expected an ICO file");
        let count = u16::from_le_bytes([ico[4], ico[5]]);
        assert!(count > 0, "application icon has no images");
        let mut group = ico[..6].to_vec();
        for (i, entry) in ico[6..6 + usize::from(count) * 16].chunks_exact(16).enumerate() {
            let id = u16::try_from(i + 1).expect("icon frame ordinal");
            let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
            let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            append(&mut res, 3, Name::Id(id), &ico[offset..offset + size]);
            group.extend_from_slice(&entry[..12]);
            group.extend_from_slice(&id.to_le_bytes());
        }
        append(&mut res, 14, Name::Id(1), &group);
    }
    if let Some(path) = manifest {
        let text = fs::read(path).expect("read silentium.toml");
        append(&mut res, 10, Name::Text("SILENTIUM"), &text);
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR")).join("app-icon.res");
    fs::write(&output, res).expect("write Windows icon resource");
    println!("cargo:rustc-link-arg={}", output.display());
}

enum Name {
    Id(u16),
    Text(&'static str),
}

fn append(out: &mut Vec<u8>, kind: u16, name: Name, data: &[u8]) {
    let mut names = Vec::new();
    names.extend_from_slice(&u16::MAX.to_le_bytes());
    names.extend_from_slice(&kind.to_le_bytes());
    match name {
        Name::Id(id) => {
            names.extend_from_slice(&u16::MAX.to_le_bytes());
            names.extend_from_slice(&id.to_le_bytes());
        }
        Name::Text(text) => {
            for unit in text.encode_utf16().chain([0]) {
                names.extend_from_slice(&unit.to_le_bytes());
            }
            names.resize(names.len().next_multiple_of(4), 0);
        }
    }
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&(8 + u32::try_from(names.len()).unwrap() + 16).to_le_bytes());
    out.extend_from_slice(&names);
    // DataVersion, MemoryFlags, LanguageId, Version, Characteristics.
    out.extend_from_slice(&[0; 16]);
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0);
}
