//! The theme block of the settings page, the same in every app: the light and dark palettes side by side,
//! then the shared values (danger color, font, icons).
//!
//! Where it is written: a release writes the user's changes to `%APPDATA%\Silentium\theme.ini` on top of the
//! built-in `styles.ini`; every running app sees the change through `watch` and applies it at once, apps started
//! later read it at start. A development build writes `Core\tests\styles.ini` instead, the file the debug panel
//! edits. A missing or broken file means the built-in theme.
//!
//! This module knows nothing of an app's Slint types: it gives plain fields, the app shows them.

use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Color,
    Choice,
    Font,
    Text,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub key: String,
    pub name: String,
    pub tip: String,
    pub kind: Kind,
    pub value: String,
    pub choices: Vec<String>,
}

/// Where a key of `styles.ini` goes in the block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Column {
    Light,
    Dark,
    Common,
}

/// Keys the block shows under the two palettes. Sizes, window buttons and animations are not a user's theme:
/// they stay in the debug panel's own blocks.
const COMMON: [&str; 3] = ["danger", "font", "icons"];

/// The column of a key, `None` for the keys the block does not show.
pub fn column(key: &str) -> Option<Column> {
    if key.starts_with("light.") || key.starts_with("accent_light") {
        Some(Column::Light)
    } else if key.starts_with("dark.") || key.starts_with("accent_dark") {
        Some(Column::Dark)
    } else if COMMON.contains(&key) {
        Some(Column::Common)
    } else {
        None
    }
}

/// The fields of the block: two columns and the shared part under them.
#[derive(Clone, Debug, Default)]
pub struct Fields {
    pub light: Vec<Field>,
    pub dark: Vec<Field>,
    pub common: Vec<Field>,
}

/// `%APPDATA%\Silentium\theme.ini`: the user's theme of the whole ecosystem.
pub fn user_file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Silentium").join("theme.ini"))
}

/// The fields described in `described` (a styles.ini with its `@name`, `@choices`, `@fonts` hints), each with
/// its value from `values` (the theme in effect).
pub fn fields(described: &str, values: &[(String, String)]) -> Fields {
    let mut result = Fields::default();
    let mut name = String::new();
    let mut tip = Vec::new();
    let mut choices = Vec::new();
    let mut fonts = false;
    for line in described.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('[') {
            (name, tip, choices, fonts) = (String::new(), Vec::new(), Vec::new(), false);
            continue;
        }
        if let Some(comment) = line.strip_prefix(';').or_else(|| line.strip_prefix('#')) {
            let comment = comment.trim();
            if let Some(rest) = comment.strip_prefix("@name") {
                name = rest.trim().to_string();
            } else if let Some(rest) = comment.strip_prefix("@choices") {
                choices = rest.trim().split('|').map(str::to_string).collect();
            } else if comment.starts_with("@fonts") {
                fonts = true;
            } else if !comment.starts_with('@') {
                tip.push(comment.to_string());
            }
            continue;
        }
        let Some((key, default)) = line.split_once('=') else { continue };
        let key = key.trim().to_string();
        let value = values.iter().rev().find(|(k, _)| *k == key).map_or_else(|| default.trim().to_string(), |(_, v)| v.clone());
        let kind = if fonts {
            Kind::Font
        } else if !choices.is_empty() {
            Kind::Choice
        } else if is_color(&value)
            && (matches!(column(&key), Some(Column::Light | Column::Dark)) || (!key.ends_with("_ms") && !is_number(&value)))
        {
            // A palette value is a color even when it has only digits (242735); elsewhere such a value is a number.
            Kind::Color
        } else {
            Kind::Text
        };
        let field = Field {
            name: if name.is_empty() { key.clone() } else { std::mem::take(&mut name) },
            tip: std::mem::take(&mut tip).join(" "),
            key: key.clone(),
            kind,
            value,
            choices: std::mem::take(&mut choices),
        };
        fonts = false;
        match column(&key) {
            Some(Column::Light) => result.light.push(field),
            Some(Column::Dark) => result.dark.push(field),
            Some(Column::Common) => result.common.push(field),
            None => {}
        }
    }
    result
}

fn is_color(value: &str) -> bool {
    matches!(value.len(), 6 | 8) && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn is_number(value: &str) -> bool {
    value.chars().all(|c| c.is_ascii_digit())
}

/// Writes one value: replaces it where the key already is (everything else in the file stays as it was),
/// or adds the line at the end. Written to a temporary file first, then renamed, so a reader never sees half.
pub fn set(path: &Path, key: &str, value: &str) -> io::Result<()> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut found = false;
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if !found
                && !trimmed.starts_with([';', '#', '['])
                && let Some((name, _)) = trimmed.split_once('=')
                && name.trim() == key
            {
                found = true;
                let indent = &line[..line.len() - trimmed.len()];
                return format!("{indent}{key} = {value}");
            }
            line.to_string()
        })
        .collect();
    if !found {
        lines.push(format!("{key} = {value}"));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("ini.tmp");
    std::fs::write(&temporary, lines.join("\r\n") + "\r\n")?;
    std::fs::rename(&temporary, path)
}
