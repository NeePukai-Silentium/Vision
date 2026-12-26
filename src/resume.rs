//! Where the last few videos were left: the player goes on from there, and the lists show it as a line.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const MOST: usize = 10;

#[derive(Clone, Deserialize, Serialize)]
struct Place {
    path: PathBuf,
    position: f64,
    duration: f64,
}

/// The latest first.
#[derive(Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Resume(Vec<Place>);

fn storage() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Silentium/Vision/resume.json"))
}

/// So much at the beginning is not worth going on from, so much at the end is as good as watched, seconds.
const EDGE: f64 = 300.0;

/// Left in the middle: it goes on from there, otherwise from the beginning. With both edges counted, what is as good as
/// watched is always past its half.
fn usable(position: f64, duration: f64) -> bool {
    position >= EDGE && duration - position > EDGE
}

impl Resume {
    pub fn load() -> Self {
        storage().and_then(|path| std::fs::read(path).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(path) = storage() {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            crate::silentium::files::atomic_write(&path, &serde_json::to_vec(self)?)?;
        }
        Ok(())
    }

    pub fn remember(&mut self, path: &Path, position: f64, duration: f64) {
        self.forget(path);
        if usable(position, duration) {
            self.0.insert(0, Place { path: path.to_owned(), position, duration });
            self.0.truncate(MOST);
        }
    }

    pub fn forget(&mut self, path: &Path) {
        self.0.retain(|place| place.path != path);
    }

    /// Where to go on from. `duration`: of the file as it is now — another one may stand under the same name.
    pub fn position(&self, path: &Path, duration: f64) -> Option<f64> {
        self.0.iter().find(|place| place.path == path && usable(place.position, duration)).map(|place| place.position)
    }

    /// How much was watched, 0..1, for the line in the lists.
    pub fn progress(&self, path: &Path) -> Option<f64> {
        let place = self.0.iter().find(|place| place.path == path)?;
        usable(place.position, place.duration).then_some(place.position / place.duration)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_was_left_far_from_both_ends_goes_on() {
        let path = Path::new("clip.mkv");
        let mut resume = Resume::default();
        let mut left = |position: f64, duration: f64| {
            resume.remember(path, position, duration);
            (resume.position(path, duration), resume.progress(path))
        };
        assert_eq!(left(10.0, 20.0), (None, None));
        assert_eq!(left(299.0, 7200.0), (None, None));
        assert_eq!(left(300.0, 7200.0), (Some(300.0), Some(300.0 / 7200.0)));
        assert_eq!(left(6899.0, 7200.0).0, Some(6899.0));
        assert_eq!(left(6900.0, 7200.0), (None, None));
        // Twelve minutes, six of them watched: neither end.
        assert_eq!(left(360.0, 720.0), (Some(360.0), Some(0.5)));
    }

    #[test]
    fn the_last_ten_are_kept_and_a_changed_file_starts_over() {
        let mut resume = Resume::default();
        for index in 0..15 {
            resume.remember(&PathBuf::from(format!("{index}.mp4")), 1000.0, 2000.0);
        }
        assert_eq!(resume.0.len(), MOST);
        assert!(resume.position(Path::new("4.mp4"), 2000.0).is_none() && resume.position(Path::new("5.mp4"), 2000.0).is_some());
        assert!(resume.position(Path::new("14.mp4"), 1200.0).is_none());
        resume.forget(Path::new("14.mp4"));
        assert!(resume.progress(Path::new("14.mp4")).is_none());
        // The list of an earlier version is another shape: it is left out, not an error.
        assert!(serde_json::from_slice::<Resume>(br#"[["a.mp4",64.0]]"#).is_err());
    }
}
