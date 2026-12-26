//! `silentium.toml`, the manifest of an app: who it is, its version, what it can do and the files it opens. It lies next
//! to the installed exe, is built into the exe as the resource `SILENTIUM` (`icon_resource::embed_app`) and is read by
//! the launcher and by the app itself when it installs itself (`install_self`).

use std::io;

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub exe: String,
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default)]
    pub components: Vec<String>,
    #[serde(default)]
    pub file_types: Vec<FileType>,
    #[serde(default)]
    pub store: Store,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FileType {
    pub extensions: Vec<String>,
    /// Whether the app may become the default program for them. Files that run or have a program of their own (`bat`,
    /// `html`) say `false`: the app only stands in their «Открыть с помощью».
    #[serde(default)]
    pub offer_default: bool,
}

/// The extensions of the groups, lower case, those the app offers itself for or the others; without those in `off`.
pub fn extensions(groups: &[FileType], offered: bool, off: &[String]) -> Vec<String> {
    let all = groups.iter().filter(|group| group.offer_default == offered).flat_map(|group| &group.extensions);
    all.map(|ext| ext.to_ascii_lowercase()).filter(|ext| !off.contains(ext)).collect()
}

/// What the launcher shows about the app when the catalog isn't at hand.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub tagline: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub features: Vec<String>,
    /// What people do with it, one sentence each.
    #[serde(default)]
    pub scenarios: Vec<String>,
    #[serde(default)]
    pub order: u32,
}

/// How ripe a version is: raw, tested, stable. The release tags end with it: `v0.5.0-albedo`, a stable one has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Nigredo,
    Albedo,
    Rubedo,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Nigredo => "Nigredo",
            Self::Albedo => "Albedo",
            Self::Rubedo => "Rubedo",
        }
    }
}

/// `1.2.3-stage`; with no stage named it is a stable version, or before the first one a raw one.
pub fn version(text: &str) -> Option<((u64, u64, u64), Stage)> {
    let mut parts = text.trim().trim_start_matches('v').splitn(2, '-');
    let mut numbers = parts.next()?.split('.').map(|part| part.parse().ok());
    let numbers = (numbers.next()??, numbers.next()??, numbers.next()??);
    let stage = match parts.next().map(str::to_ascii_lowercase).as_deref() {
        Some("nigredo") => Stage::Nigredo,
        Some("albedo") => Stage::Albedo,
        Some("rubedo") => Stage::Rubedo,
        _ if numbers.0 > 0 => Stage::Rubedo,
        _ => Stage::Nigredo,
    };
    Some((numbers, stage))
}

/// The same numbers of a riper stage are newer too.
pub fn newer(installed: &str, candidate: &str) -> bool {
    matches!((version(installed), version(candidate)), (Some(installed), Some(candidate)) if candidate > installed)
}

/// «Albedo 0.5.0».
pub fn shown_version(text: &str) -> String {
    version(text).map_or_else(|| text.to_string(), |((major, minor, patch), stage)| format!("{} {major}.{minor}.{patch}", stage.label()))
}

impl Manifest {
    pub fn parse(text: &str) -> io::Result<Self> {
        let manifest: Self = toml::from_str(text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let mut components = std::collections::BTreeSet::new();
        if !valid_id(&manifest.id)
            || !valid_name(&manifest.name)
            || manifest.exe != format!("{}.exe", manifest.id)
            || !valid_version(&manifest.version)
            || manifest.components.iter().any(|id| !valid_id(id) || !components.insert(id))
            || manifest
                .file_types
                .iter()
                .flat_map(|group| &group.extensions)
                .any(|ext| ext.is_empty() || ext.len() > 16 || !ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Некорректный манифест приложения"));
        }
        Ok(manifest)
    }
}

/// `1.2.3` with an optional `-stage`.
fn valid_version(text: &str) -> bool {
    let core = text.trim_start_matches('v').split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3 && parts.iter().all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 48 && id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-') && !reserved(id)
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 48 && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') && !reserved(name)
}

pub fn reserved(name: &str) -> bool {
    let name = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    matches!(name.as_str(), "CON" | "NUL" | "PRN" | "AUX")
        || name
            .strip_prefix("COM")
            .or_else(|| name.strip_prefix("LPT"))
            .is_some_and(|suffix| matches!(suffix, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_riper_stage_breaks_ties_at_equal_numbers() {
        assert!(newer("0.3.2-nigredo", "0.3.2-albedo") && newer("0.3.2-albedo", "v0.3.2-rubedo") && newer("0.3.2-rubedo", "0.3.3-nigredo"));
        assert!(!newer("0.3.2-rubedo", "0.3.2-nigredo") && !newer("1.0.0", "1.0.0-rubedo") && !newer("1.0.0", "нет"));
        assert!(newer("0.1.0", "0.1.0-albedo"));
        assert_eq!(shown_version("0.5.0-albedo"), "Albedo 0.5.0");
        assert_eq!(shown_version("1.0.0"), "Rubedo 1.0.0");
    }
}
