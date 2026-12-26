//! Small pictures of the whole video for the hint over the seek bar, made in the background after opening: one key
//! frame for each of up to 100 even places, the middle first, then the halves, so the hint is of use at once.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;

use crate::video::{Media, Tools};

/// How wide the pictures are, in pixels.
pub const WIDTH: u32 = 160;
const MOST: usize = 100;

/// How many places a video of this length gets: one in two seconds, no more than 100.
pub fn count(duration: f64) -> usize {
    ((duration / 2.0).ceil() as usize).clamp(1, MOST)
}

/// The time of place `index` of `count`: the middle of its share of the video.
pub fn time_of(index: usize, count: usize, duration: f64) -> f64 {
    (index as f64 + 0.5) * duration / count as f64
}

/// The order the places are made in: the middle, then the middles of the halves, and so on, each place once.
pub fn order(count: usize) -> Vec<usize> {
    let mut order = Vec::with_capacity(count);
    let mut ranges = std::collections::VecDeque::from([(0, count)]);
    while let Some((from, to)) = ranges.pop_front() {
        if from >= to {
            continue;
        }
        let middle = (from + to) / 2;
        order.push(middle);
        ranges.push_back((from, middle));
        ranges.push_back((middle + 1, to));
    }
    order
}

/// The place that is ready and nearest to `time`, if any is.
pub fn nearest(ready: &[bool], duration: f64, time: f64) -> Option<usize> {
    let count = ready.len();
    if count == 0 || duration <= 0.0 {
        return None;
    }
    let wanted = ((time / duration * count as f64).floor() as isize).clamp(0, count as isize - 1) as usize;
    (0..count).filter(|&index| ready[index]).min_by_key(|&index| index.abs_diff(wanted))
}

/// One picture: its place and its pixels.
pub struct Thumb {
    pub generation: u64,
    pub index: usize,
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Makes the pictures of `path` in a thread; it stops as soon as `current` is no longer `generation`.
pub fn start(tools: Tools, path: PathBuf, media: Media, generation: u64, current: Arc<AtomicU64>, send: Sender<Thumb>) {
    std::thread::spawn(move || {
        let count = count(media.duration);
        for index in order(count) {
            if current.load(Ordering::Relaxed) != generation {
                return;
            }
            let Ok((pixels, width, height)) = tools.keyframe(&path, time_of(index, count, media.duration), media, WIDTH) else { continue };
            if send.send(Thumb { generation, index, pixels, width, height }).is_err() {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_comes_once_middle_first() {
        for count in [1, 2, 3, 7, 50, 100] {
            let order = order(count);
            let mut sorted = order.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, (0..count).collect::<Vec<_>>(), "count {count}");
        }
        assert_eq!(order(100)[0], 50);
    }

    #[test]
    fn the_nearest_ready_place_is_shown() {
        let mut ready = vec![false; 10];
        assert_eq!(nearest(&ready, 100.0, 42.0), None);
        ready[2] = true;
        ready[7] = true;
        assert_eq!(nearest(&ready, 100.0, 42.0), Some(2));
        assert_eq!(nearest(&ready, 100.0, 66.0), Some(7));
        assert_eq!(nearest(&ready, 100.0, 1000.0), Some(7));
        assert_eq!(count(30.0), 15);
        assert_eq!(count(7200.0), 100);
        assert!((time_of(0, 10, 100.0) - 5.0).abs() < 1e-9);
    }
}
