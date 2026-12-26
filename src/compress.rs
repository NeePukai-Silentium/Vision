//! «Сжатие» of the edit: another frame size, codec and file size, with the frame on screen compared before and after.
//! The comparison follows the settings by itself.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use slint::{ComponentHandle, Image, SharedPixelBuffer, Timer, TimerMode};

use crate::color::{Grade, Look};
use crate::edit::Press;
use crate::editor::output::{self, Preset};
use crate::player::scaled;
use crate::video::compress::{self, Codec, Options, Span, Work};
use crate::video::{Media, Paint, Tools};
use crate::{Icons, MainWindow, MenuEntry, Player, task};

/// How much is encoded for the comparison (seconds): enough for the encoder to settle, little enough to be quick.
const SAMPLE_SECONDS: f64 = 1.2;
/// The frame compared is this far into the sample: its first one is a key frame, better than the rest.
const LEAD: f64 = 0.5;
/// The settings rest this long before the comparison is made again.
const REST: Duration = Duration::from_millis(350);

pub struct Compressor {
    window: slint::Weak<MainWindow>,
    player: Rc<RefCell<Player>>,
    /// The sample being made for the comparison; a new one stops it.
    sample: RefCell<Arc<AtomicBool>>,
    rest: Timer,
    /// The frame before, in its full size, and the place it is of: read once.
    before: RefCell<Option<(PathBuf, f64, Image)>>,
}

/// «940 КБ», «1,9 МБ», «123 МБ».
pub fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb < 1.0 {
        return format!("{:.0} КБ", (bytes as f64 / 1000.0).max(1.0));
    }
    if mb >= 100.0 { format!("{mb:.0} МБ") } else { format!("{mb:.1} МБ").replace('.', ",") }
}

fn bitrate(kbps: f64) -> String {
    if kbps >= 1000.0 { format!("{:.1} Мбит/с", kbps / 1000.0).replace('.', ",") } else { format!("{kbps:.0} кбит/с") }
}

fn to_image(picture: &image::RgbaImage) -> Image {
    Image::from_rgba8(SharedPixelBuffer::clone_from_slice(picture.as_raw(), picture.width(), picture.height()))
}

/// Frame presets for video: the original, percents and the usual heights (no «long side» presets of pictures).
fn presets() -> Vec<(Preset, &'static str)> {
    output::PRESETS.iter().copied().filter(|(preset, _)| !matches!(preset, Preset::Long(_))).collect()
}

/// «12,5»: how the field shows a size.
fn plain_megabytes(bytes: u64) -> String {
    format!("{}", bytes as f64 / 1_000_000.0).replace('.', ",")
}

/// «12», «12,5», «12.5 МБ» → bytes; empty → none.
fn parse_megabytes(text: &str) -> Option<Option<u64>> {
    let text = text.trim().trim_end_matches(['М', 'Б', 'м', 'б', 'M', 'B', 'm', 'b']).trim().replace(',', ".");
    if text.is_empty() {
        return Some(None);
    }
    let value = text.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0)?;
    Some(Some((value * 1_000_000.0) as u64))
}

/// For the comparison at `current`: where the sample starts, the time of the compared frame in the video and in the
/// sample. FFmpeg gives the first frame not before a time, so the times are counted in frames and stand just before
/// them: both sides show the same frame.
fn moments(current: f64, duration: f64, length: f64, fps: f64) -> (f64, f64, f64) {
    let last = ((duration - length).max(0.0) * fps).floor();
    let start = ((current - LEAD) * fps).floor().clamp(0.0, last);
    let least = (LEAD / 2.0).min(length / 2.0) * fps;
    let most = (length * fps - 2.0).max(0.0);
    let into = ((current * fps + 0.01).floor() - start).max(least.floor()).min(most.floor());
    let before = |frame: f64, part: f64| ((frame - part) / fps).max(0.0);
    (before(start, 0.1), before(start + into, 0.5), before(into, 0.5))
}

/// The numbers and the switches of the tab, for the edit as it is.
pub fn show(window: &MainWindow, player: &Player) {
    let Some(media) = player.media else { return };
    let press = &player.edit.press;
    let options = &press.options;
    let media = media.cut(&player.edit.parts());
    window.set_has_audio(media.audio);
    window.set_out_width(options.width.to_string().into());
    window.set_out_height(options.height.to_string().into());
    window.set_frame_text(format!("{}×{}", options.width, options.height).into());
    window.set_keep_audio(options.audio);
    window.set_codec(Codec::ALL.iter().position(|codec| *codec == options.codec).unwrap_or(0) as i32);
    window.set_quality(f32::from(options.quality));
    if let Some(target) = options.target_bytes {
        window.set_target_mb(plain_megabytes(target).into());
    }
    window.set_compress_mode(match (press.on, options.target_bytes) {
        (false, _) => 0,
        (true, None) => 1,
        (true, Some(_)) => 2,
    });
    let known = media.bytes > 0;
    window.set_before_size(if known && press.on { format!("из {}", megabytes(media.bytes)) } else { String::new() }.into());
    window.set_result_change("".into());
    if !press.on {
        window.set_result_size("Качество оригинала".into());
        window.set_compress_note("".into());
        return;
    }
    let plan = compress::plan(&media, options);
    window.set_result_size(format!("{}{}", if options.target_bytes.is_some() { "" } else { "≈ " }, megabytes(plan.bytes)).into());
    if known {
        let change = (plan.bytes as f64 / media.bytes as f64 - 1.0) * 100.0;
        window.set_result_change(format!("{}{:.0} %", if change > 0.5 { "+" } else { "−" }, change.abs()).into());
        window.set_smaller(change <= 0.5);
    }
    let (note, bad) = if plan.too_small {
        ("Слишком мало для такого кадра".to_string(), true)
    } else if output::upscales((options.width, options.height), (media.width, media.height)) {
        ("Кадр больше исходного".to_string(), false)
    } else {
        (bitrate(f64::from(plan.video_kbps)), false)
    };
    window.set_compress_note(note.into());
    window.set_compress_note_bad(bad);
}

/// What a comparison is made of.
struct Asked {
    tools: Tools,
    path: PathBuf,
    media: Media,
    current: f64,
    options: Options,
    look: Look,
}

/// The two sides of the comparison.
struct Pair {
    before: Option<image::RgbaImage>,
    after: image::RgbaImage,
    bytes: u64,
}

impl Asked {
    /// Encodes a moment of the video as the file will be and takes the same frame out of both.
    fn make(&self, folder: &Path, (start, at, into): (f64, f64, f64), length: f64, wanted: bool, cancel: &AtomicBool) -> std::io::Result<Pair> {
        std::fs::create_dir_all(folder)?;
        let sample = folder.join("sample").with_extension(self.options.codec.extension());
        std::thread::scope(|scope| {
            let before = wanted.then(|| scope.spawn(|| self.tools.frame_at(&self.path, at)));
            let filters = Grade::new(&self.look).map(|grade| grade.filters(folder, &self.media, false)).transpose()?;
            let work = Work {
                source: &self.path,
                media: &self.media,
                clips: &[],
                span: Span { start, length: Some(length) },
                paint: filters.as_deref().map(|filters| Paint { filters, folder }),
                options: self.options,
                container: self.options.codec.container(),
            };
            let made = self.tools.compress(&work, &sample, &|_| {}, cancel).and_then(|(_, bytes)| Ok((self.tools.frame_at(&sample, into)?, bytes)));
            let before = before.map(|thread| thread.join().unwrap_or_else(|_| Err(std::io::Error::other("чтение кадра оборвалось")))).transpose()?;
            let (after, bytes) = made?;
            Ok(Pair { before, after, bytes })
        })
    }
}

impl Compressor {
    pub fn new(window: &MainWindow, player: Rc<RefCell<Player>>) -> Rc<Self> {
        let compressor = Rc::new(Self {
            window: window.as_weak(),
            player,
            sample: RefCell::default(),
            rest: Timer::default(),
            before: RefCell::default(),
        });
        compressor.connect(window);
        compressor
    }

    fn options(&self) -> Options {
        self.player.borrow().edit.press.options
    }

    fn base(&self) -> (u32, u32) {
        self.player.borrow().media.map_or((2, 2), |media| (media.width, media.height))
    }

    /// Another way to press: the numbers at once, the comparison when the settings rest. `done`: the slider is let go.
    fn change(self: &Rc<Self>, change: impl FnOnce(&mut Options), done: bool) {
        self.press(|press| change(&mut press.options), done);
    }

    fn press(self: &Rc<Self>, change: impl FnOnce(&mut Press), done: bool) {
        self.player.borrow_mut().press(change, done);
    }

    fn set_size(self: &Rc<Self>, width: u32, height: u32) {
        self.change(|options| (options.width, options.height) = compress::even(width, height), true);
    }

    /// The frame on screen is another one, or is pressed another way: compared anew once that rests.
    fn compare_later(self: &Rc<Self>) {
        self.sample.borrow().store(true, Ordering::Relaxed);
        let weak = Rc::downgrade(self);
        self.rest.start(TimerMode::SingleShot, REST, move || {
            if let Some(compressor) = weak.upgrade() {
                compressor.compare();
            }
        });
    }

    fn compare(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else { return };
        if !Player::has_tools(&self.player) {
            return;
        }
        let asked = {
            let player = self.player.borrow();
            let (Some(media), Some(tools)) = (player.media, player.tools.clone()) else { return };
            if !player.editing || player.playing || !player.edit.press.on || window.get_exporting() {
                return;
            }
            let mut options = player.edit.press.options;
            // The size asked for is of the pieces, the bitrate is worked out for the whole video.
            let part = media.cut(&player.edit.parts()).duration / media.duration.max(0.1);
            options.target_bytes = options.target_bytes.map(|bytes| (bytes as f64 / part.max(0.001)) as u64);
            Asked { tools, path: player.path.clone(), media, current: player.current, options, look: player.edit.look }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        *self.sample.borrow_mut() = cancel.clone();
        let length = SAMPLE_SECONDS.min(asked.media.duration.max(0.1));
        let places = moments(asked.current, asked.media.duration, length, if asked.media.fps > 1.0 { asked.media.fps } else { 30.0 });
        let (path, at, current) = (asked.path.clone(), places.1, asked.current);
        let known = self.before.borrow().as_ref().filter(|(file, known, _)| *file == path && *known == at).map(|(.., picture)| picture.clone());
        window.set_after_label("Станет · обновляется…".into());
        let owner = Rc::downgrade(self);
        let (stop, wanted) = (cancel.clone(), known.is_none());
        task::run(
            move || {
                let folder = std::env::temp_dir().join(format!("vision-sample-{}-{:p}", std::process::id(), Arc::as_ptr(&cancel)));
                let result = asked.make(&folder, places, length, wanted, &cancel);
                let _ = std::fs::remove_dir_all(&folder);
                result
            },
            move |result| {
                let (Some(compressor), Some(result)) = (owner.upgrade(), result) else { return };
                let Some(window) = compressor.window.upgrade() else { return };
                {
                    // Played on, or gone to another place: the picture is of no use any more.
                    let player = compressor.player.borrow();
                    if stop.load(Ordering::Relaxed) || !player.editing || player.playing || player.path != path || player.current != current {
                        return;
                    }
                }
                match result {
                    Ok(Pair { before, after, bytes }) => {
                        let Some(before) = before.as_ref().map(to_image).or(known) else { return };
                        let size = before.size();
                        window.set_before_label(format!("Было · {}×{}", size.width, size.height).into());
                        window.set_before(before.clone());
                        *compressor.before.borrow_mut() = Some((path, at, before));
                        let kbps = bytes as f64 * 8.0 / length / 1000.0;
                        window.set_after_label(format!("Станет · {}×{} · {}", after.width(), after.height(), bitrate(kbps)).into());
                        // Both sides of the curtain as many pixels: the renderer rounds the step of each picture by
                        // itself, and at some sizes two different ones would not meet at the line.
                        let same = (after.width(), after.height()) == (size.width, size.height);
                        let grown = (!same).then(|| scaled(after.as_raw(), after.width(), after.height(), size.width, size.height)).flatten();
                        window.set_after(match grown {
                            Some(pixels) => Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&pixels, size.width, size.height)),
                            None => to_image(&after),
                        });
                    }
                    Err(error) => {
                        window.set_after_label("Станет".into());
                        crate::toast(&window, format!("Не удалось сравнить: {error}"), true);
                    }
                }
            },
        );
    }

    /// The list of frame sizes; the last row opens the fields for another one.
    pub fn frame_entries(&self, icons: &Icons) -> Vec<MenuEntry> {
        let base = self.base();
        let options = self.options();
        let custom = self.window.upgrade().is_some_and(|window| window.get_custom_frame());
        let mut chosen = false;
        let mut rows: Vec<MenuEntry> = presets()
            .iter()
            .map(|(preset, name)| {
                let (w, h) = output::preset_size(*preset, base);
                let (w, h) = compress::even(w, h);
                let checked = !custom && !chosen && (w, h) == (options.width, options.height);
                chosen |= checked;
                MenuEntry { text: (*name).into(), trailing: format!("{w}×{h}").into(), checked, ..Default::default() }
            })
            .collect();
        rows.push(MenuEntry { separator: true, ..Default::default() });
        rows.push(MenuEntry { icon: icons.get_pencil(), text: "Свой размер…".into(), checked: custom, ..Default::default() });
        rows
    }

    fn connect(self: &Rc<Self>, window: &MainWindow) {
        // Called while the player is held: only the timer starts here.
        let c = self.clone();
        window.on_compare_wanted(move || c.compare_later());
        let c = self.clone();
        window.on_frame_picked(move |row| {
            let Some(window) = c.window.upgrade() else { return };
            match presets().get(row as usize) {
                Some((preset, _)) => {
                    window.set_custom_frame(false);
                    window.set_keep_ratio(true);
                    let (w, h) = output::preset_size(*preset, c.base());
                    c.set_size(w, h);
                }
                None => window.set_custom_frame(true),
            }
        });
        let c = self.clone();
        window.on_size_typed(move |is_width, text| {
            let Some(window) = c.window.upgrade() else { return };
            let base = c.base();
            let options = c.options();
            let Some(value) = output::parse_side(&text, if is_width { base.0 } else { base.1 }) else {
                show(&window, &c.player.borrow());
                return;
            };
            let (w, h) = if window.get_keep_ratio() {
                output::keep_ratio(base, is_width.then_some(value), (!is_width).then_some(value))
            } else if is_width {
                (value, options.height)
            } else {
                (options.width, value)
            };
            c.set_size(w, h);
        });
        let c = self.clone();
        window.on_ratio_toggled(move || {
            let Some(window) = c.window.upgrade() else { return };
            window.set_keep_ratio(!window.get_keep_ratio());
            if window.get_keep_ratio() {
                let (w, h) = output::keep_ratio(c.base(), Some(c.options().width), None);
                c.set_size(w, h);
            }
        });
        let c = self.clone();
        window.on_codec_picked(move |index| {
            let codec = Codec::ALL.get(index as usize).copied().unwrap_or(Codec::H264);
            c.change(|options| options.codec = codec, true);
        });
        let c = self.clone();
        window.on_compress_mode_picked(move |mode| {
            let now = {
                let player = c.player.borrow();
                let Some(media) = player.media else { return };
                compress::plan(&media.cut(&player.edit.parts()), &player.edit.press.options).bytes
            };
            c.press(
                |press| {
                    press.on = mode != 0;
                    match mode {
                        1 => press.options.target_bytes = None,
                        // An exact size starts from what the quality gives, in whole tenths.
                        2 => press.options.target_bytes = Some((now as f64 / 100_000.0).round().max(1.0) as u64 * 100_000),
                        _ => {}
                    }
                },
                true,
            );
        });
        let c = self.clone();
        window.on_target_typed(move |text| {
            let kept = c.options().target_bytes;
            let target = parse_megabytes(&text).flatten().or(kept);
            c.change(|options| options.target_bytes = target, true);
        });
        let c = self.clone();
        window.on_quality_changed(move |value, done| {
            let quality = value.round().clamp(1.0, 100.0) as u8;
            if done || quality != c.options().quality {
                c.change(|options| options.quality = quality, done);
            }
        });
        let c = self.clone();
        window.on_audio_toggled(move || c.change(|options| options.audio = !options.audio, true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn megabytes_are_read_like_a_person_writes_them() {
        assert_eq!(parse_megabytes(""), Some(None));
        assert_eq!(parse_megabytes("12"), Some(Some(12_000_000)));
        assert_eq!(parse_megabytes("12,5 МБ"), Some(Some(12_500_000)));
        assert_eq!(parse_megabytes("8mb"), Some(Some(8_000_000)));
        assert_eq!(parse_megabytes("-3"), None);
        assert_eq!(parse_megabytes("много"), None);
    }

    #[test]
    fn both_sides_of_the_comparison_are_the_same_frame_at_30() {
        both_sides_are_the_same_frame("30");
    }

    #[test]
    fn both_sides_of_the_comparison_are_the_same_frame_at_29_97() {
        both_sides_are_the_same_frame("30000/1001");
    }

    #[test]
    fn both_sides_of_the_comparison_are_the_same_frame_at_50() {
        both_sides_are_the_same_frame("50");
    }

    /// Real encoding: the frame «after» is the very frame «before», with every codec and wherever the video stands.
    fn both_sides_are_the_same_frame(rate: &str) {
        let (Some(tools), Some(tree)) = (Tools::discover(), crate::silentium::config::dev_tree()) else {
            eprintln!("FFmpeg не найден — проверка пропущена");
            return;
        };
        let folder = std::env::temp_dir().join(format!("vision-compare-test-{}-{}", std::process::id(), rate.replace('/', "-")));
        std::fs::create_dir_all(&folder).unwrap();
        let ffmpeg = tree.join(r"Shared\ffmpeg\bin\ffmpeg.exe");
        let distance = |a: &image::RgbaImage, b: &image::RgbaImage| {
            a.as_raw().iter().zip(b.as_raw()).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / a.as_raw().len() as f64
        };
        {
            // Every frame has its own even shade: a neighbour differs by six of 255.
            let source = folder.join("source.mp4");
            let status = std::process::Command::new(&ffmpeg)
                .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
                .arg(format!("color=black:size=320x180:rate={rate}:duration=4,format=gray,geq=lum='20+mod(N,30)*7',format=yuv420p"))
                .args(["-f", "lavfi", "-i", "sine=duration=4", "-c:v", "mpeg4", "-q:v", "1", "-bf", "0", "-c:a", "aac"])
                .arg(&source)
                .status()
                .unwrap();
            assert!(status.success(), "{status}");
            let media = tools.probe(&source).unwrap();
            for codec in Codec::ALL {
                for current in [0.0, 1.0, 1.517, 2.34, 3.9] {
                    let (start, at, into) = moments(current, media.duration, SAMPLE_SECONDS, media.fps);
                    let options = Options { width: 320, height: 180, codec, target_bytes: None, quality: 90, audio: true };
                    let sample = folder.join(format!("sample.{}", codec.extension()));
                    let _ = std::fs::remove_file(&sample);
                    let work = Work {
                        source: &source,
                        media: &media,
                        clips: &[],
                        span: Span { start, length: Some(SAMPLE_SECONDS) },
                        paint: None,
                        options,
                        container: codec.container(),
                    };
                    tools.compress(&work, &sample, &|_| {}, &AtomicBool::new(false)).unwrap();
                    let off = distance(&tools.frame_at(&source, at).unwrap(), &tools.frame_at(&sample, into).unwrap());
                    assert!(off < 2.5, "{codec:?}, {rate} fps, {current} s: {off:.1}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}
