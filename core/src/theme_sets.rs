//! Theme sets: pairs «light + dark» the user picks in an app's settings (Ecosystem.md, «Набор тем»).
//!
//! - The built-in set is the palette of `styles.ini` (with the user's changes of `theme.ini`).
//! - An app that brings its own set writes it to `%APPDATA%\Silentium\themes\<id>.ini` at start (`register`);
//!   its uninstaller removes the file, so only sets of installed apps are offered.
//! - The choice is `%APPDATA%\Silentium\theme-choice.ini`: the set and the mode of the whole ecosystem, and the
//!   apps that keep their own (`app.<Имя> = <id>, <light|dark>`).
//!
//! A set file holds only palette keys (`light.*`, `dark.*`, `accent_*`) and its `name`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::config;
use super::user_theme::{self, Column};

pub const BUILT_IN_ID: &str = "silentium";
pub const BUILT_IN_NAME: &str = "Лаванда и индиго";
const CHOICE_FILE: &str = "theme-choice.ini";

#[derive(Clone, Debug)]
pub struct ThemeSet {
    pub id: String,
    pub name: String,
    /// Palette keys only.
    pub values: Vec<(String, String)>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Choice {
    pub id: String,
    pub dark: bool,
}

impl Default for Choice {
    fn default() -> Self {
        Self { id: BUILT_IN_ID.to_string(), dark: true }
    }
}

fn silentium_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Silentium"))
}

/// `%APPDATA%\Silentium\themes`.
pub fn themes_folder() -> Option<PathBuf> {
    silentium_dir().map(|dir| dir.join("themes"))
}

/// `%APPDATA%\Silentium\theme-choice.ini`.
pub fn choice_file() -> Option<PathBuf> {
    silentium_dir().map(|dir| dir.join(CHOICE_FILE))
}

fn palette(values: Vec<(String, String)>) -> Vec<(String, String)> {
    values.into_iter().filter(|(key, _)| matches!(user_theme::column(key), Some(Column::Light | Column::Dark))).collect()
}

/// Writes the whole file through a temporary one, so a reader never sees half of it.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let pending = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = fs::write(&pending, text.replace("\r\n", "\n").replace('\n', "\r\n")).and_then(|()| fs::rename(&pending, path));
    if result.is_err() {
        let _ = fs::remove_file(&pending);
    }
    result
}

/// Puts an app's own set into the ecosystem: `text` is its file (`name = …` and the palette keys).
/// The file is written only when it differs, so the other apps aren't woken for nothing.
pub fn register(id: &str, text: &str) -> io::Result<()> {
    let path = themes_folder().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA is unavailable"))?.join(format!("{id}.ini"));
    let normalized = text.replace("\r\n", "\n").replace('\n', "\r\n");
    if fs::read_to_string(&path).is_ok_and(|old| old == normalized) {
        return Ok(());
    }
    write_atomic(&path, &normalized)
}

/// The built-in set (palette of `built_in`, a styles.ini) first, then the sets of the installed apps by name.
pub fn list(built_in: &str) -> Vec<ThemeSet> {
    let mut sets = Vec::new();
    if let Some(entries) = themes_folder().and_then(|folder| fs::read_dir(folder).ok()) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()).map(str::to_string) else {
                continue;
            };
            if path.extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("ini")) || id == BUILT_IN_ID {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let values = config::values(&text);
            let name = values.iter().find(|(key, _)| key == "name").map_or_else(|| id.clone(), |(_, value)| value.clone());
            sets.push(ThemeSet { id, name, values: palette(values) });
        }
    }
    sets.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    sets.insert(0, ThemeSet { id: BUILT_IN_ID.to_string(), name: BUILT_IN_NAME.to_string(), values: palette(config::values(built_in)) });
    sets
}

/// What `theme-choice.ini` says.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Choices {
    pub ecosystem: Choice,
    /// Apps with their own choice, by app name.
    pub apps: Vec<(String, Choice)>,
}

fn mode(value: &str) -> Option<bool> {
    match value.trim() {
        "dark" => Some(true),
        "light" => Some(false),
        _ => None,
    }
}

fn mode_name(dark: bool) -> &'static str {
    if dark { "dark" } else { "light" }
}

impl Choices {
    /// A missing or broken file: the built-in set, dark.
    pub fn read() -> Self {
        let mut choices = Self::default();
        let Some(text) = choice_file().and_then(|path| fs::read_to_string(path).ok()) else {
            return choices;
        };
        for (key, value) in config::values(&text) {
            if key == "theme" && !value.is_empty() {
                choices.ecosystem.id = value;
            } else if key == "mode" {
                choices.ecosystem.dark = mode(&value).unwrap_or(true);
            } else if let Some(app) = key.strip_prefix("app.") {
                let (id, dark) = value.split_once(',').unwrap_or((value.as_str(), "dark"));
                if !id.trim().is_empty() && !app.is_empty() {
                    choices.apps.push((app.to_string(), Choice { id: id.trim().to_string(), dark: mode(dark).unwrap_or(true) }));
                }
            }
        }
        choices
    }

    pub fn write(&self) -> io::Result<()> {
        let path = choice_file().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA is unavailable"))?;
        let mut text = format!(
            "; Набор тем экосистемы Silentium. Пишут приложения, выбор — в их настройках.\ntheme = {}\nmode = {}\n",
            self.ecosystem.id,
            mode_name(self.ecosystem.dark)
        );
        for (app, choice) in &self.apps {
            text.push_str(&format!("app.{app} = {}, {}\n", choice.id, mode_name(choice.dark)));
        }
        write_atomic(&path, &text)
    }

    /// The choice in effect for `app`, and whether it is the app's own.
    pub fn effective(&self, app: &str) -> (Choice, bool) {
        match self.apps.iter().find(|(name, _)| name == app) {
            Some((_, choice)) => (choice.clone(), true),
            None => (self.ecosystem.clone(), false),
        }
    }

    /// Sets `app`'s choice: its own when `own`, otherwise the ecosystem's (and the app loses its own).
    /// `reset_others` also drops the own choices of the other apps.
    pub fn choose(&mut self, app: &str, choice: Choice, own: bool, reset_others: bool) {
        if reset_others {
            self.apps.retain(|(name, _)| name == app);
        }
        self.apps.retain(|(name, _)| name != app);
        if own {
            self.apps.push((app.to_string(), choice));
        } else {
            self.ecosystem = choice;
        }
    }
}
