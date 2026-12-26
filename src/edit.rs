//! The edit: the pieces of the video on one track, its colors and how it is pressed, with undo, and what the track shows — where each piece
//! is, how loud it is and its frames.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use slint::{Image, Model, Rgba8Pixel, SharedPixelBuffer, VecModel};

use crate::ClipView;
use crate::color::Look;
use crate::editor::timeline::{Clip, Timeline};
use crate::video::compress::{Codec, Options};

const UNDO_STEPS: usize = 200;
/// More frames than this are not kept for the track.
const MOST_FRAMES: usize = 600;

/// A small frame of the track, `ratio` of the video wide.
pub type Frame = SharedPixelBuffer<Rgba8Pixel>;

/// A frame the track wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Moment {
    /// Milliseconds of the file.
    pub time: u64,
    /// The last frame before `time`, not the one at it: a piece ends with it.
    pub last: bool,
    /// The neighbours are this far away: a frame this close is as good.
    pub rough: bool,
}

/// How the new file is pressed; off — it keeps the quality of the original.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Press {
    pub on: bool,
    pub options: Options,
}

impl Press {
    /// Of a video this large, not touched yet.
    pub fn of(width: u32, height: u32, audio: bool) -> Self {
        Self { on: false, options: Options { width, height, codec: Codec::H264, target_bytes: None, quality: 60, audio } }
    }
}

impl Default for Press {
    fn default() -> Self {
        Self::of(2, 2, true)
    }
}

/// What a step of undo brings back.
#[derive(Clone)]
struct State {
    timeline: Timeline,
    selected: usize,
    look: Look,
    press: Press,
}

/// A row of the track: the piece it shows (pieces never overlap, so the start names one) or one that is closing up.
struct Row {
    start: u64,
    gone: bool,
}

/// What the edit makes of the video: the parts of it one after another, the colors, how it is pressed. A cut alone
/// changes nothing.
#[derive(Clone, PartialEq)]
struct Outcome {
    name: String,
    parts: Vec<(u64, u64)>,
    look: Look,
    press: Option<Options>,
}

#[derive(Default)]
pub struct Edit {
    /// The name the user gave the new file, without its extension; empty — none.
    pub name: String,
    pub timeline: Timeline,
    pub selected: usize,
    pub look: Look,
    pub press: Press,
    /// What the video starts from: nothing pressed, its own size.
    own: Press,
    /// What is in a file already, and what is being written to one.
    saved: Option<Outcome>,
    saving: Option<Outcome>,
    /// What was before the slider that is being dragged.
    drag_before: Option<(Look, Press)>,
    undo: Vec<State>,
    redo: Vec<State>,
    rows: Vec<Row>,
    model: Rc<VecModel<ClipView>>,
    /// Where the dragged piece would land.
    drop_at: Option<usize>,
    /// How loud the video is, in even parts of its length; none until it is read.
    loudness: Option<Vec<u8>>,
    duration: u64,
    waves: HashMap<(u64, u64, u32), Image>,
    /// Width to height of the video.
    ratio: f32,
    /// How large the frames of the track are, in pixels of the screen.
    tile: (u32, u32),
    /// The frames made so far; none — asked for, or there is no such frame.
    frames: BTreeMap<Moment, Option<Frame>>,
    /// What the track shows now, the ends of the pieces first.
    wanted: Vec<Moment>,
}

impl Edit {
    pub fn new(duration: u64, ratio: f32, own: Press) -> Self {
        Self { timeline: Timeline::new(duration), duration, ratio, press: own, own, ..Default::default() }
    }

    pub fn model(&self) -> Rc<VecModel<ClipView>> {
        self.model.clone()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The track is no longer the whole video in its order.
    pub fn recut(&self) -> bool {
        let mut at = 0;
        !self.timeline.clips.iter().all(|clip| std::mem::replace(&mut at, clip.end) == clip.start) || at != self.duration
    }

    /// Anything to save.
    pub fn changed(&self) -> bool {
        self.recut() || !self.look.is_neutral() || self.press.on
    }

    /// The parts of the video one after another; pieces that were only cut apart are one part.
    pub fn parts(&self) -> Vec<(u64, u64)> {
        let mut parts: Vec<(u64, u64)> = Vec::new();
        for clip in &self.timeline.clips {
            match parts.last_mut() {
                Some(last) if last.1 == clip.start => last.1 = clip.end,
                _ => parts.push((clip.start, clip.end)),
            }
        }
        parts
    }

    fn outcome(&self) -> Outcome {
        Outcome { name: self.name.clone(), parts: self.parts(), look: self.look, press: self.press.on.then_some(self.press.options) }
    }

    /// There are changes that are neither in a file nor on the way to one.
    pub fn unsaved(&self) -> bool {
        let now = Some(self.outcome());
        (self.changed() || !self.name.is_empty()) && now != self.saved && now != self.saving
    }

    /// The edit as it is now is being written to a file; `saved` tells how that ended.
    pub fn save_started(&mut self) {
        self.saving = Some(self.outcome());
    }

    pub fn saved(&mut self, ok: bool) {
        let written = self.saving.take();
        if ok {
            self.saved = written;
        }
    }

    fn state(&self) -> State {
        State { timeline: self.timeline.clone(), selected: self.selected, look: self.look, press: self.press }
    }

    fn swap(&mut self, state: State) -> State {
        let now = self.state();
        (self.timeline, self.selected, self.look, self.press) = (state.timeline, state.selected, state.look, state.press);
        now
    }

    fn keep(&mut self, before: State) {
        self.undo.push(before);
        if self.undo.len() > UNDO_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn step(&mut self, change: impl FnOnce(&mut Timeline) -> bool) -> bool {
        let before = self.state();
        let done = change(&mut self.timeline);
        if done {
            self.keep(before);
        }
        done
    }

    /// Other colors; the whole drag of a slider (`done` at its end) is one step of undo.
    pub fn paint(&mut self, change: impl FnOnce(&mut Look), done: bool) {
        self.set(|look, _| change(look), done);
    }

    /// The same for how the file is pressed.
    pub fn press(&mut self, change: impl FnOnce(&mut Press), done: bool) {
        self.set(|_, press| change(press), done);
    }

    fn set(&mut self, change: impl FnOnce(&mut Look, &mut Press), done: bool) {
        let before = *self.drag_before.get_or_insert((self.look, self.press));
        change(&mut self.look, &mut self.press);
        if done {
            self.drag_before = None;
            if before != (self.look, self.press) {
                self.keep(State { look: before.0, press: before.1, ..self.state() });
            }
        }
    }

    /// Back to the whole video in its order.
    pub fn uncut(&mut self) -> bool {
        let whole = Timeline::new(self.duration);
        let done = self.step(|timeline| std::mem::replace(timeline, whole.clone()) != whole);
        if done {
            self.selected = 0;
        }
        done
    }

    /// Back to the quality and the size of the original.
    pub fn unpress(&mut self) {
        let own = self.own;
        self.press(|press| *press = own, true);
    }

    pub fn split(&mut self, position: u64) -> bool {
        let Some((index, _)) = self.timeline.source_at(position) else { return false };
        let done = self.step(|timeline| timeline.split(position));
        if done {
            self.selected = index + 1;
        }
        done
    }

    pub fn remove(&mut self) -> bool {
        let selected = self.selected;
        let done = self.timeline.clips.len() > 1 && self.step(|timeline| timeline.remove(selected));
        if done {
            self.selected = selected.min(self.timeline.clips.len() - 1);
        }
        done
    }

    pub fn undo(&mut self) -> bool {
        let Some(before) = self.undo.pop() else { return false };
        let now = self.swap(before);
        self.redo.push(now);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(after) = self.redo.pop() else { return false };
        let now = self.swap(after);
        self.undo.push(now);
        true
    }

    /// The piece with the place `source` (ms of the file) and where that is on the track; none when it was cut out.
    pub fn place_of(&self, source: u64) -> Option<(usize, u64)> {
        let mut before = 0;
        for (index, clip) in self.timeline.clips.iter().enumerate() {
            // The very end of the video belongs to its last piece.
            if source >= clip.start && (source < clip.end || source == clip.end && clip.end == self.duration) {
                return Some((index, before + source - clip.start));
            }
            before += clip.duration();
        }
        None
    }

    /// The place of the file (ms) at `position` of the track.
    pub fn source_of(&self, position: u64) -> Option<u64> {
        let last = self.timeline.duration().saturating_sub(1);
        self.timeline.source_at(position.min(last)).map(|(_, source)| source)
    }

    pub fn clip_of_row(&self, row: usize) -> Option<usize> {
        let row = self.rows.get(row).filter(|row| !row.gone)?;
        self.timeline.clips.iter().position(|clip| clip.start == row.start)
    }

    // ---- Dragging a piece ----

    /// The piece of `row` is held with its middle at `middle` of the track: the others make room for it.
    pub fn drag(&mut self, row: usize, middle: f64) {
        let Some(from) = self.clip_of_row(row) else { return };
        let total = self.timeline.duration().max(1) as f64;
        let dragged = self.timeline.clips[from];
        let left = middle * total - dragged.duration() as f64 / 2.0;
        let mut others = self.timeline.clone();
        others.clips.remove(from);
        let mut at = 0.0;
        let mut target = 0;
        for clip in &others.clips {
            if left <= at + clip.duration() as f64 / 2.0 {
                break;
            }
            at += clip.duration() as f64;
            target += 1;
        }
        if self.drop_at == Some(target) {
            return;
        }
        self.drop_at = Some(target);
        others.clips.insert(target, dragged);
        let mut before = 0;
        for clip in &others.clips {
            if clip.start != dragged.start
                && let Some(index) = self.rows.iter().position(|row| !row.gone && row.start == clip.start)
                && let Some(mut view) = self.model.row_data(index)
            {
                view.x = (before as f64 / total) as f32;
                self.model.set_row_data(index, view);
            }
            before += clip.duration();
        }
    }

    /// The piece of `row` is let go. Returns whether the order changed.
    pub fn drop(&mut self, row: usize) -> bool {
        let (Some(to), Some(from)) = (self.drop_at.take(), self.clip_of_row(row)) else { return false };
        let done = self.step(|timeline| timeline.reorder(from, to));
        self.selected = if done { to } else { from };
        done
    }

    // ---- What the track shows ----

    /// Brings the rows to the pieces: pieces that are still there slide to their places, the ones that are gone close up
    /// (`sweep` takes them away afterwards), the ones that came back open. `width`: the track in pixels of the screen,
    /// `height`: its frames, `loud`: the sound under them.
    pub fn show(&mut self, width: f32, height: f32, loud: f32) {
        let total = self.timeline.duration().max(1) as f64;
        let mut before = 0;
        let mut places = HashMap::new();
        for (index, clip) in self.timeline.clips.iter().enumerate() {
            places.insert(clip.start, (index, *clip, (before as f64 / total) as f32, (clip.duration() as f64 / total) as f32));
            before += clip.duration();
        }
        // A closing piece shrinks to the edge of the piece before it.
        for index in 0..self.rows.len() {
            if self.rows[index].gone || places.contains_key(&self.rows[index].start) {
                continue;
            }
            self.rows[index].gone = true;
            if let Some(mut view) = self.model.row_data(index) {
                let left = view.x + view.width / 2.0;
                view.x = self
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(other, row)| {
                        let (_, _, x, width) = places.get(&row.start)?;
                        (self.model.row_data(other)?.x < left).then_some(x + width)
                    })
                    .fold(0.0, f32::max);
                view.width = 0.0;
                view.gone = true;
                self.model.set_row_data(index, view);
            }
        }
        let tile_height = (height as u32).clamp(1, 512);
        let tile = (((height * self.ratio) as u32).clamp(1, 2048), tile_height);
        if tile != self.tile {
            self.tile = tile;
            self.frames.clear();
        }
        self.wanted.clear();
        let mut drawn = HashSet::new();
        for clip in self.timeline.clips.clone() {
            let (index, _, x, share) = places[&clip.start];
            let pixels = ((share * width) as u32).clamp(1, 4096);
            drawn.insert((clip.start, clip.end, pixels));
            let wave = self.wave(clip, pixels, loud as u32);
            let moments = moments(clip, pixels, tile.0);
            let strip = self.strip(&moments, pixels);
            self.wanted.extend(moments);
            let view = ClipView {
                x,
                width: share,
                index: index as i32,
                label: format!("{}–{}", crate::clock(clip.start as f64 / 1000.0), crate::clock(clip.end as f64 / 1000.0)).into(),
                has_picture: strip.is_some(),
                picture: strip.unwrap_or_default(),
                has_wave: wave.is_some(),
                wave: wave.unwrap_or_default(),
                gone: false,
            };
            match self.rows.iter().position(|row| !row.gone && row.start == clip.start) {
                Some(row) => self.model.set_row_data(row, view),
                None => {
                    self.rows.push(Row { start: clip.start, gone: false });
                    self.model.push(view);
                }
            }
        }
        self.waves.retain(|key, _| drawn.contains(key));
        self.wanted.sort_by_key(|moment| !moment.last);
        if self.frames.len() > MOST_FRAMES {
            let wanted: HashSet<u64> = self.wanted.iter().map(|moment| moment.time).collect();
            self.frames.retain(|moment, _| wanted.contains(&moment.time));
        }
    }

    /// The frames of a piece side by side; in the place of one that isn't made yet stands the nearest that is.
    fn strip(&self, moments: &[Moment], width: u32) -> Option<Image> {
        let made: Vec<(u64, &Frame)> = self.frames.iter().filter_map(|(moment, frame)| Some((moment.time, frame.as_ref()?))).collect();
        if made.is_empty() {
            return None;
        }
        let mut strip = Frame::new(width, self.tile.1);
        let pixels = strip.make_mut_slice();
        for (place, moment) in moments.iter().enumerate() {
            let own = self.frames.get(moment).and_then(Option::as_ref);
            let Some(frame) = own.or_else(|| made.iter().min_by_key(|(time, _)| time.abs_diff(moment.time)).map(|(_, frame)| *frame)) else { continue };
            // They stand from the right: the last frame at the very end, the first one cut by the edge.
            let right = i64::from(width) - place as i64 * i64::from(self.tile.0);
            let left = right - i64::from(self.tile.0);
            let hidden = (-left).max(0) as usize;
            for (row, source) in frame.as_slice().chunks_exact(frame.width() as usize).enumerate() {
                let from = row * width as usize + left.max(0) as usize;
                pixels[from..from + source.len() - hidden].copy_from_slice(&source[hidden..]);
            }
        }
        Some(Image::from_rgba8(strip))
    }

    /// Takes away the rows that have closed up.
    pub fn sweep(&mut self) {
        for index in (0..self.rows.len()).rev() {
            if self.rows[index].gone {
                self.rows.remove(index);
                self.model.remove(index);
            }
        }
    }

    pub fn has_loudness(&self) -> bool {
        self.loudness.is_some()
    }

    pub fn set_loudness(&mut self, loudness: Vec<u8>) {
        self.loudness = Some(loudness);
        self.waves.clear();
    }

    /// The next frame the track lacks, and its size. Each is asked for once.
    pub fn wanted_frame(&mut self) -> Option<(Moment, (u32, u32))> {
        let moment = self.wanted.iter().copied().find(|moment| !self.frames.contains_key(moment))?;
        self.frames.insert(moment, None);
        Some((moment, self.tile))
    }

    /// The frame that was asked for (`size` — as it was then); returns whether it is of use.
    pub fn set_frame(&mut self, moment: Moment, frame: Frame) -> bool {
        let fits = (frame.width(), frame.height()) == self.tile;
        if fits {
            self.frames.insert(moment, Some(frame));
        }
        fits
    }

    /// The loudness along one piece, drawn at the size it is shown: a soft hill.
    fn wave(&mut self, clip: Clip, width: u32, height: u32) -> Option<Image> {
        let loudness = self.loudness.as_ref()?;
        let height = height.clamp(8, 256);
        if let Some(wave) = self.waves.get(&(clip.start, clip.end, width)) {
            return Some(wave.clone());
        }
        let wave = Image::from_rgba8_premultiplied(draw_wave(loudness, clip, self.duration, width, height));
        self.waves.insert((clip.start, clip.end, width), wave.clone());
        Some(wave)
    }
}

/// The frames for a piece `width` pixels wide, from its end to its start: as many as it has room for. The times go by
/// round steps, so a window of another width mostly finds the frames that are there.
fn moments(clip: Clip, width: u32, tile: u32) -> Vec<Moment> {
    let span = clip.duration() as f64 * f64::from(tile) / f64::from(width.max(1));
    let mut step = 100;
    while (step * 4) as f64 <= span {
        step *= 2;
    }
    let mut moments = vec![Moment { time: clip.end, last: true, rough: false }];
    moments.extend((1..width.div_ceil(tile)).map(|place| {
        let middle = (clip.end as f64 - (f64::from(place) + 0.5) * span).max(clip.start as f64) as u64;
        Moment { time: (middle / step * step).max(clip.start), last: false, rough: span > 4000.0 }
    }));
    moments
}

/// Takes the comb out of the levels: each becomes the mean of those around it.
fn smooth(levels: &[f32], around: usize) -> Vec<f32> {
    let mut sums = vec![0.0];
    for level in levels {
        sums.push(sums[sums.len() - 1] + level);
    }
    (0..levels.len())
        .map(|x| {
            let (from, to) = (x.saturating_sub(around), (x + around + 1).min(levels.len()));
            (sums[to] - sums[from]) / (to - from) as f32
        })
        .collect()
}

fn draw_wave(loudness: &[u8], clip: Clip, duration: u64, width: u32, height: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let part = |x: f64| {
        let time = clip.start as f64 + clip.duration() as f64 * x / f64::from(width);
        ((time / duration.max(1) as f64 * loudness.len() as f64) as usize).min(loudness.len().saturating_sub(1))
    };
    let levels: Vec<f32> = (0..width)
        .map(|x| {
            let (from, to) = (part(f64::from(x)), part(f64::from(x) + 1.0).max(part(f64::from(x)) + 1));
            loudness[from..to.min(loudness.len())].iter().copied().max().map_or(0.0, |level| f32::from(level) / 255.0 * height as f32)
        })
        .collect();
    // Three times over it is a smooth curve.
    let around = (height / 6) as usize;
    let levels = smooth(&smooth(&smooth(&levels, around), around), around);
    let row = pixels.make_mut_slice();
    for (x, level) in levels.iter().enumerate() {
        let top = height as f32 - level.max(1.0);
        for y in top.max(0.0) as u32..height {
            let cover = (y as f32 + 1.0 - top).clamp(0.0, 1.0);
            let light = (255.0 * cover * WAVE_STRENGTH) as u8;
            row[y as usize * width as usize + x] = Rgba8Pixel::new(light, light, light, light);
        }
    }
    pixels
}

/// How light the loudness is on its strip.
const WAVE_STRENGTH: f32 = 0.55;

#[cfg(test)]
mod tests {
    use super::*;

    fn edit() -> Edit {
        let mut edit = Edit::new(10_000, 16.0 / 9.0, Press::default());
        assert!(edit.split(4_000) && edit.split(7_000));
        edit
    }

    #[test]
    fn undo_and_redo_walk_the_same_way() {
        let mut edit = edit();
        edit.selected = 1;
        assert!(edit.remove());
        assert_eq!(edit.timeline.duration(), 7_000);
        let removed = edit.timeline.clone();
        assert!(edit.undo());
        assert_eq!((edit.timeline.duration(), edit.selected), (10_000, 1));
        assert!(edit.redo());
        assert_eq!(edit.timeline, removed);
        assert!(edit.undo() && edit.undo() && edit.undo() && !edit.undo());
        assert!(!edit.changed());
        assert!(edit.split(100));
        assert!(!edit.can_redo(), "a new change drops what was undone");
    }

    #[test]
    fn only_what_is_in_no_file_is_unsaved() {
        let mut edit = edit();
        assert!(!edit.unsaved(), "cuts alone change nothing");
        assert!(edit.remove());
        assert!(edit.unsaved());
        edit.save_started();
        assert!(!edit.unsaved(), "it is being written");
        edit.saved(false);
        assert!(edit.unsaved(), "it was not written");
        edit.save_started();
        edit.paint(|look| look.strength = 0.5, true);
        edit.paint(|look| look.filter = 1, true);
        edit.saved(true);
        assert!(edit.unsaved(), "changed while it was written");
        assert!(edit.undo() && edit.undo());
        assert!(!edit.unsaved(), "back to what is in the file");
        assert!(edit.split(1_000));
        assert!(!edit.unsaved());
        edit.name = "Отпуск".into();
        assert!(edit.unsaved(), "only the name is another");
        edit.save_started();
        edit.saved(true);
        assert!(!edit.unsaved());
    }

    #[test]
    fn a_dragged_piece_lands_where_it_is_held() {
        let mut edit = edit();
        edit.show(1000.0, 60.0, 20.0);
        // The first piece (0–4 s) to the very end.
        edit.drag(0, 0.95);
        assert!(edit.drop(0));
        assert_eq!(edit.timeline.clips.iter().map(|clip| clip.start).collect::<Vec<_>>(), [4_000, 7_000, 0]);
        assert_eq!(edit.selected, 2);
        assert!(edit.changed());
        assert_eq!(edit.place_of(0), Some((2, 6_000)));
        assert_eq!(edit.source_of(6_000), Some(0));
        // Held in its own place, it stays.
        edit.show(1000.0, 60.0, 20.0);
        edit.drag(0, 0.8);
        assert!(!edit.drop(0));
    }

    #[test]
    fn a_removed_piece_closes_up_where_it_was_and_then_goes() {
        let mut edit = edit();
        edit.show(1000.0, 60.0, 20.0);
        edit.selected = 1;
        assert!(edit.remove());
        edit.show(1000.0, 60.0, 20.0);
        let model = edit.model();
        assert_eq!(model.row_count(), 3);
        let gone = model.row_data(1).unwrap();
        assert!(gone.gone && gone.width == 0.0 && (gone.x - 4.0 / 7.0).abs() < 1e-4, "{}", gone.x);
        assert!(edit.clip_of_row(1).is_none());
        edit.sweep();
        assert_eq!(model.row_count(), 2);
        assert_eq!(edit.clip_of_row(1), Some(1));
        // And opens again.
        assert!(edit.undo());
        edit.show(1000.0, 60.0, 20.0);
        assert_eq!(model.row_count(), 3);
    }

    #[test]
    fn the_wave_is_drawn_at_the_bottom() {
        let loudness: Vec<u8> = (0..100).map(|part| if part < 50 { 0 } else { 255 }).collect();
        let wave = draw_wave(&loudness, Clip { start: 0, end: 1000 }, 1000, 40, 20);
        let at = |x: usize, y: usize| wave.as_slice()[y * 40 + x].a;
        assert_eq!(at(3, 10), 0);
        assert!(at(37, 10) > 0 && at(3, 19) > 0);
        // One even tone, no brighter edge.
        assert_eq!(wave.as_slice().iter().map(|pixel| pixel.a).max(), Some((255.0 * WAVE_STRENGTH) as u8));
    }

    #[test]
    fn frames_fill_a_piece_from_its_end() {
        let clip = Clip { start: 2_000, end: 12_000 };
        // Ten seconds on 1000 pixels, a frame takes 300: three whole ones and a part of the fourth.
        let frames = moments(clip, 1000, 300);
        assert_eq!(frames.iter().map(|moment| moment.time).collect::<Vec<_>>(), [12_000, 7_200, 4_000, 2_000]);
        assert!(frames[0].last && !frames[1].last);
        // Too narrow even for one: only the end.
        assert_eq!(moments(clip, 100, 300).len(), 1);

        let mut edit = Edit::new(10_000, 2.0, Press::default());
        edit.show(300.0, 50.0, 20.0);
        let (first, size) = edit.wanted_frame().unwrap();
        assert_eq!((first.time, first.last, size), (10_000, true, (100, 50)));
        assert!(edit.model().row_data(0).is_some_and(|view| !view.has_picture));
        let paint = |shade: u8| {
            let mut frame = Frame::new(100, 50);
            frame.make_mut_slice().fill(Rgba8Pixel::new(shade, 0, 0, 255));
            frame
        };
        assert!(edit.set_frame(first, paint(9)));
        assert!(!edit.set_frame(first, Frame::new(10, 5)), "made for another size of the track");
        let (second, _) = edit.wanted_frame().unwrap();
        edit.set_frame(second, paint(5));
        edit.show(300.0, 50.0, 20.0);
        let strip = edit.model().row_data(0).unwrap().picture.to_rgba8().unwrap();
        let red = |x: usize| strip.as_slice()[x].r;
        // The third isn't made: the nearest stands in.
        assert_eq!((strip.width(), red(299), red(150), red(50)), (300, 9, 5, 5));
    }

    #[test]
    fn a_tab_goes_back_to_the_start_in_one_step() {
        let mut edit = edit();
        edit.press(|press| (press.on, press.options.quality) = (true, 30), true);
        assert!(edit.remove() && edit.unsaved());
        assert!(edit.uncut() && !edit.uncut());
        assert_eq!((edit.timeline.clips.len(), edit.selected), (1, 0));
        assert!(edit.changed(), "still pressed");
        edit.unpress();
        assert!(!edit.changed() && edit.press == Press::default());
        assert!(edit.undo() && edit.press.on && edit.press.options.quality == 30);
        assert!(edit.undo() && edit.timeline.clips.len() == 2);
    }

    #[test]
    fn pieces_cut_apart_are_still_one_part() {
        let mut edit = edit();
        let whole = edit.parts();
        assert_eq!(whole, [(0, 10_000)]);
        assert!(edit.undo() && edit.parts() == whole);
        assert!(edit.redo() && edit.remove() && edit.parts() != whole);
    }

    #[test]
    fn a_drag_of_a_color_slider_is_one_step() {
        let mut edit = Edit::new(10_000, 2.0, Press::default());
        for value in [0.1, 0.2, 0.3] {
            edit.paint(|look| look.adjust.contrast = value, false);
        }
        edit.paint(|_| {}, true);
        assert!(edit.changed());
        assert!(edit.split(5_000));
        assert!(edit.undo() && edit.look.adjust.contrast == 0.3);
        assert!(edit.undo() && edit.look == Look::default() && !edit.undo());
        assert!(!edit.changed());
        assert!(edit.redo() && edit.look.adjust.contrast == 0.3);
    }
}
