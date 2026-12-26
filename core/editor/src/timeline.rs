use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clip {
    pub start: u64,
    pub end: u64,
}

impl Clip {
    pub fn duration(self) -> u64 {
        self.end.saturating_sub(self.start)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timeline {
    pub clips: Vec<Clip>,
}

impl Timeline {
    pub fn new(duration: u64) -> Self {
        Self { clips: (duration != 0).then_some(Clip { start: 0, end: duration }).into_iter().collect() }
    }

    pub fn duration(&self) -> u64 {
        self.clips.iter().map(|clip| clip.duration()).fold(0, u64::saturating_add)
    }

    pub fn source_at(&self, mut position: u64) -> Option<(usize, u64)> {
        for (index, clip) in self.clips.iter().enumerate() {
            if position < clip.duration() {
                return Some((index, clip.start + position));
            }
            position -= clip.duration();
        }
        None
    }

    pub fn split(&mut self, position: u64) -> bool {
        let Some((index, source)) = self.source_at(position) else { return false };
        if source == self.clips[index].start {
            return false;
        }
        let old_end = std::mem::replace(&mut self.clips[index].end, source);
        self.clips.insert(index + 1, Clip { start: source, end: old_end });
        true
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.clips.len() {
            return false;
        }
        self.clips.remove(index);
        true
    }

    pub fn reorder(&mut self, from: usize, to: usize) -> bool {
        if from >= self.clips.len() || to >= self.clips.len() || from == to {
            return false;
        }
        let clip = self.clips.remove(from);
        self.clips.insert(to, clip);
        true
    }

    pub fn trim(&mut self, index: usize, start: u64, end: u64) -> bool {
        let Some(clip) = self.clips.get_mut(index) else { return false };
        if start < clip.start || end > clip.end || end <= start {
            return false;
        }
        *clip = Clip { start, end };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_clips_adjacent() {
        let mut timeline = Timeline::new(1000);
        assert!(timeline.split(300));
        assert!(!timeline.split(300));
        assert!(timeline.split(600));
        assert!(timeline.reorder(2, 0));
        assert_eq!(timeline.source_at(399), Some((0, 999)));
        assert_eq!(timeline.source_at(400), Some((1, 0)));
        assert!(timeline.trim(0, 650, 950));
        assert!(timeline.remove(1));
        assert_eq!(timeline.duration(), 600);
        assert_eq!(timeline.source_at(300), Some((1, 300)));
        assert_eq!(timeline.source_at(600), None);
    }
}
