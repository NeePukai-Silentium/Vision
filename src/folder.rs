//! The other videos of the open video's folder: for PgUp / PgDn, ⏮ ⏭ and the list at the right edge.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use crate::video::Tools;

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "mov", "avi", "m4v", "wmv", "flv", "f4v", "ts", "m2ts", "mts", "3gp", "3g2", "ogv", "vob", "mpg", "mpeg",
    "gif", "apng", "webp",
];
/// The lengths of no more videos than this are read for the list.
const PROBED: usize = 400;

pub fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Names as Explorer orders them: the numbers in them by value («2» before «10»).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let take = |chars: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(c) = chars.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(c);
                        chars.next();
                    }
                    digits
                };
                let (x, y) = (take(&mut a), take(&mut b));
                let (tx, ty) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                let order = tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

/// The videos of a folder in Explorer's order.
pub fn videos(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    // The kind of an entry comes with the folder: no file of it is touched.
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir()))
        .map(|entry| entry.path())
        .filter(|path| is_video(path))
        .collect();
    files.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
    files
}

/// The video `step` places from `current` in `files`.
pub fn neighbor(files: &[PathBuf], current: &Path, step: i32) -> Option<PathBuf> {
    let index = files.iter().position(|path| path == current)? as i64 + i64::from(step);
    usize::try_from(index).ok().and_then(|index| files.get(index).cloned())
}

/// Reads the lengths of `files` in a thread, one message per file: (`generation`, index, seconds).
pub fn probe_lengths(tools: Tools, files: Vec<PathBuf>, generation: u64, send: Sender<(u64, usize, f64)>) {
    std::thread::spawn(move || {
        for (index, path) in files.iter().enumerate().take(PROBED) {
            let Ok(media) = tools.probe(path) else { continue };
            if send.send((generation, index, media.duration)).is_err() {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_ordered_like_explorer() {
        let mut names = vec!["clip 10.mp4", "Clip 2.mp4", "clip 1.mp4", "a.mp4"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["a.mp4", "clip 1.mp4", "Clip 2.mp4", "clip 10.mp4"]);
    }

    #[test]
    fn neighbors_stop_at_the_ends() {
        let files: Vec<PathBuf> = ["1.mp4", "2.mp4", "3.mp4"].iter().map(PathBuf::from).collect();
        assert_eq!(neighbor(&files, Path::new("2.mp4"), 1), Some(PathBuf::from("3.mp4")));
        assert_eq!(neighbor(&files, Path::new("1.mp4"), -1), None);
        assert_eq!(neighbor(&files, Path::new("3.mp4"), 1), None);
        assert!(is_video(Path::new("x.MKV")) && !is_video(Path::new("x.mp3")));
    }
}
