use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct InstalledApp {
    pub version: String,
    pub exe: PathBuf,
    #[serde(default)]
    pub provides: Vec<String>,
    /// The formats the user turned off for it in the launcher: those it may be the default program for, and of the others
    /// those it doesn't stand in «Открыть с помощью» of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats_off: Vec<String>,
    /// Of all its formats, those it doesn't stand in «Открыть с помощью» of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_with_off: Vec<String>,
}

impl InstalledApp {
    /// A new record of the app keeps what the user chose before.
    pub fn with_choice_of(self, before: Option<&Self>) -> Self {
        let Some(before) = before else { return self };
        Self { formats_off: before.formats_off.clone(), open_with_off: before.open_with_off.clone(), ..self }
    }
}

pub type InstalledApps = BTreeMap<String, InstalledApp>;

const KNOWN: &[(&str, &str, &[&str])] = &[
    ("pictora", "Pictora", &["image.view", "image.edit", "image.optimize"]),
    ("vision", "Vision", &["video.view", "video.quickedit"]),
    ("cinemora", "Cinemora", &["video.edit"]),
    ("collecta", "Collecta", &["media.library"]),
    ("scriptora", "Scriptora", &["text.edit"]),
    ("arca", "Arca", &["archive"]),
    ("silentium", "Silentium", &[]),
];

/// Where all that is published stands, a repository for each app.
pub const GITHUB: &str = "https://raw.githubusercontent.com/NeePukai-Silentium";

/// What an app keeps on this computer: its settings, lists and caches.
pub fn data_folder(app: &str) -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Silentium").join(app))
}

pub fn install_root() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs").join("Silentium"))
}

pub fn installed(root: &Path) -> io::Result<InstalledApps> {
    let contents = std::fs::read_to_string(root.join("installed.toml"))?;
    toml::from_str(&contents).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub fn find(id: &str) -> Option<PathBuf> {
    let known = KNOWN.iter().find(|(name, _, _)| *name == id);
    if let Some(root) = install_root() {
        match installed(&root) {
            Ok(records) => {
                if let Some(path) = records.get(id).map(|app| root.join(&app.exe)).filter(|path| path.is_file()) {
                    return Some(path);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some((id, name, _)) = known {
                    let path = root.join(name).join(format!("{id}.exe"));
                    if path.is_file() {
                        return Some(path);
                    }
                }
            }
            Err(_) => {}
        }
    }
    let (id, name, _) = known?;
    if cfg!(feature = "dev") {
        let mut places: Vec<PathBuf> = super::config::dev_tree().into_iter().collect();
        places.extend(std::env::current_exe().ok()?.ancestors().skip(1).map(Path::to_path_buf));
        for ancestor in &places {
            let release = ancestor.join(format!("_{name}")).join("build").join("release");
            for path in [release.join(format!("{id}-dev.exe")), release.join(format!("{id}.exe"))] {
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    None
}

pub fn provides(capability: &str) -> Option<PathBuf> {
    if let Some(root) = install_root()
        && let Ok(records) = installed(&root)
        && let Some(path) = records
            .values()
            .filter(|app| app.provides.iter().any(|name| name == capability))
            .map(|app| root.join(&app.exe))
            .find(|path| path.is_file())
    {
        return Some(path);
    }
    KNOWN.iter().filter(|(_, _, names)| names.contains(&capability)).find_map(|(id, _, _)| find(id))
}

pub fn launch(id: &str, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> io::Result<Child> {
    let exe = find(id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Приложение не установлено"))?;
    Command::new(exe).args(args).spawn()
}
