//! The videos the user opened lately (not the ones paged to inside the player), for the start page: how long each is,
//! when it was opened, and a small frame of it (`thumbs\<number>.png` next to `recent.json`).

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use slint::{Rgba8Pixel, SharedPixelBuffer};

const MOST: usize = 24;
/// How wide the frames of the list are, in pixels.
pub const THUMB_WIDTH: u32 = 192;

#[derive(Clone, Deserialize, Serialize)]
pub struct Entry {
    pub path: PathBuf,
    pub duration: f64,
    /// Seconds since 1970.
    pub opened: u64,
}


fn folder() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Silentium\Vision"))
}

/// Where the frame of a video is kept.
pub fn thumb_path(video: &Path) -> Option<PathBuf> {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    video.to_string_lossy().to_lowercase().hash(&mut hasher);
    Some(folder()?.join("thumbs").join(format!("{:016x}.png", hasher.finish())))
}

/// The frame a video was left at, if one was kept.
pub fn saved_thumb(video: &Path) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let picture = image::open(thumb_path(video)?).ok()?.into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(picture.as_raw(), picture.width(), picture.height()))
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[derive(Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Recent(Vec<Entry>);

impl Recent {
    /// The list as it was saved. The files themselves aren't looked at here: a sleeping disk would hold the start up.
    pub fn load() -> Self {
        folder()
            .and_then(|folder| std::fs::read(folder.join("recent.json")).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Drops the videos that are no longer there.
    pub fn forget(&mut self, gone: &[PathBuf]) {
        self.0.retain(|entry| !gone.contains(&entry.path));
    }


    pub fn save(&self) {
        let Some(folder) = folder() else { return };
        if std::fs::create_dir_all(&folder).is_ok()
            && let Ok(bytes) = serde_json::to_vec(self)
        {
            let _ = crate::silentium::files::atomic_write(&folder.join("recent.json"), &bytes);
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.0
    }

    /// The video goes to the top. Returns the frames of videos that dropped off the list
    /// (to be removed).
    pub fn remember(&mut self, path: &Path, duration: f64) -> Vec<PathBuf> {
        self.0.retain(|entry| entry.path != path);
        self.0.insert(0, Entry { path: path.to_owned(), duration, opened: now() });
        self.0.split_off(self.0.len().min(MOST)).into_iter().filter_map(|entry| thumb_path(&entry.path)).collect()
    }

    pub fn get(&self, path: &Path) -> Option<&Entry> {
        self.0.iter().find(|entry| entry.path == path)
    }
}

/// «Сегодня, 14:05», «Вчера, 9:30», «12.11.2026».
pub fn date_text(seconds: u64) -> String {
    let Some((year, month, day, hour, minute)) = local(seconds) else { return String::new() };
    let today = local(now()).map(|(y, m, d, ..)| (y, m, d));
    let yesterday = local(now().saturating_sub(86_400)).map(|(y, m, d, ..)| (y, m, d));
    if today == Some((year, month, day)) {
        format!("Сегодня, {hour}:{minute:02}")
    } else if yesterday == Some((year, month, day)) {
        format!("Вчера, {hour}:{minute:02}")
    } else {
        format!("{day:02}.{month:02}.{year}")
    }
}

/// The local date and time of a moment.
fn local(seconds: u64) -> Option<(u16, u16, u16, u16, u16)> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
    use windows::Win32::System::Time::FileTimeToSystemTime;
    let ticks = seconds.checked_add(11_644_473_600)?.checked_mul(10_000_000)?;
    let utc = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut local = FILETIME::default();
    let mut calendar = SYSTEMTIME::default();
    unsafe { FileTimeToLocalFileTime(&utc, &mut local).and_then(|()| FileTimeToSystemTime(&local, &mut calendar)) }.ok()?;
    Some((calendar.wYear, calendar.wMonth, calendar.wDay, calendar.wHour, calendar.wMinute))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_keeps_the_latest_once() {
        let mut recent = Recent::default();
        recent.remember(Path::new("a.mp4"), 100.0);
        recent.remember(Path::new("b.mp4"), 100.0);
        recent.remember(Path::new("a.mp4"), 100.0);
        assert_eq!(recent.entries().len(), 2);
        assert_eq!(recent.entries()[0].path, Path::new("a.mp4"));
        // The list of an earlier version has more in it and is read as it is.
        assert!(serde_json::from_slice::<Recent>(br#"[{"path":"a","duration":1.0,"position":2.0,"opened":3}]"#).is_ok());
        for index in 0..30 {
            recent.remember(&PathBuf::from(format!("{index}.mp4")), 1.0);
        }
        assert_eq!(recent.entries().len(), MOST);
        assert!(!date_text(now()).is_empty());
    }
}
