//! Making a smaller copy of a video: another frame size, another codec, a file size in megabytes.
//! The bitrate is computed from the target size, or from the quality for the frame size and rate — then it is always
//! below the source's own. The encoders are tried from hardware to software, and a result that came out larger than
//! asked (or than the source) is encoded again with a lower rate.

use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Export, Media, Paint, Tools, command, joined};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Vp9,
    Av1,
}

impl Codec {
    pub const ALL: [Codec; 4] = [Codec::H264, Codec::Hevc, Codec::Vp9, Codec::Av1];

    pub fn name(self) -> &'static str {
        match self {
            Self::H264 => "MP4 · H.264 — открывается везде",
            Self::Hevc => "MP4 · H.265 — меньше, нужен новый плеер",
            Self::Vp9 => "WebM · VP9 — для сайтов",
            Self::Av1 => "MP4 · AV1 — самый маленький, медленно",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "H.265",
            Self::Vp9 => "VP9",
            Self::Av1 => "AV1",
        }
    }

    pub fn extension(self) -> &'static str {
        if self == Self::Vp9 { "webm" } else { "mp4" }
    }

    /// How many bits a codec needs for the same look, compared to H.264.
    fn efficiency(self) -> f64 {
        match self {
            Self::H264 => 1.0,
            Self::Hevc => 0.65,
            Self::Vp9 => 0.7,
            Self::Av1 => 0.55,
        }
    }

    /// Encoders from the fastest (graphics card) to the one that always works; each with its own flags for a bitrate.
    fn encoders(self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Self::H264 => &[
                ("h264_nvenc", &["-rc", "vbr", "-pix_fmt", "yuv420p"]),
                ("h264_qsv", &["-pix_fmt", "nv12"]),
                ("h264_amf", &["-rc", "vbr_peak", "-pix_fmt", "nv12"]),
                ("h264_mf", &["-rate_control", "u_vbr", "-pix_fmt", "nv12"]),
                ("libopenh264", &["-rc_mode", "bitrate", "-pix_fmt", "yuv420p"]),
            ],
            Self::Hevc => &[
                ("hevc_nvenc", &["-rc", "vbr", "-pix_fmt", "yuv420p", "-tag:v", "hvc1"]),
                ("hevc_qsv", &["-pix_fmt", "nv12", "-tag:v", "hvc1"]),
                ("hevc_amf", &["-rc", "vbr_peak", "-pix_fmt", "nv12", "-tag:v", "hvc1"]),
                ("hevc_mf", &["-rate_control", "u_vbr", "-pix_fmt", "nv12", "-tag:v", "hvc1"]),
            ],
            Self::Vp9 => &[("libvpx-vp9", &["-deadline", "good", "-cpu-used", "4", "-row-mt", "1", "-pix_fmt", "yuv420p"])],
            Self::Av1 => &[
                ("av1_nvenc", &["-rc", "vbr", "-pix_fmt", "yuv420p"]),
                ("av1_qsv", &["-pix_fmt", "nv12"]),
                ("av1_amf", &["-rc", "vbr_peak", "-pix_fmt", "nv12"]),
                ("libsvtav1", &["-preset", "8", "-pix_fmt", "yuv420p"]),
            ],
        }
    }

    /// The container a new file gets.
    pub fn container(self) -> Export {
        if self == Self::Vp9 { Export::Webm } else { Export::Mp4 }
    }

    /// Whether a file of this kind can hold it.
    pub fn fits(self, container: Export) -> bool {
        match container {
            Export::Mp4 | Export::Mkv => true,
            Export::Mov => matches!(self, Self::H264 | Self::Hevc),
            Export::Webm => matches!(self, Self::Vp9 | Self::Av1),
            Export::Gif | Export::Webp => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub width: u32,
    pub height: u32,
    pub codec: Codec,
    /// The file size to reach; `None` — as the quality gives.
    pub target_bytes: Option<u64>,
    /// 1–100, used without a target size.
    pub quality: u8,
    pub audio: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub video_kbps: u32,
    pub audio_kbps: u32,
    pub bytes: u64,
    /// The target is so small that the picture will fall apart.
    pub too_small: bool,
}

/// Bits per pixel per frame of H.264 for a quality: 0.03 (blocks) … 0.2 (indistinguishable).
fn bits_per_pixel(quality: u8) -> f64 {
    let q = f64::from(quality.clamp(1, 100)) / 100.0;
    0.025 + q * q * 0.175
}

/// An even frame size (needed by 4:2:0 video) of at least 2×2.
pub fn even(width: u32, height: u32) -> (u32, u32) {
    ((width.max(2) / 2) * 2, (height.max(2) / 2) * 2)
}

/// `media`: the source, only as long as what is made of it (`Media::cut`).
pub fn plan(media: &Media, options: &Options) -> Plan {
    let duration = media.duration.max(0.1);
    let pixels = f64::from(options.width) * f64::from(options.height);
    let fps = if media.fps > 0.0 { media.fps.min(120.0) } else { 30.0 };
    let audio = options.audio && media.audio;
    // The least bitrate that still gives a watchable picture at this size.
    let floor = pixels * fps * 0.012 * options.codec.efficiency() / 1000.0;
    match options.target_bytes {
        Some(target) => {
            let total_kbps = target as f64 * 8.0 / duration / 1000.0 * 0.97;
            let audio_kbps = if !audio {
                0.0
            } else if total_kbps > 1500.0 {
                128.0
            } else if total_kbps > 400.0 {
                96.0
            } else {
                48.0
            };
            let video_kbps = (total_kbps - audio_kbps).max(30.0);
            Plan {
                video_kbps: video_kbps.round() as u32,
                audio_kbps: audio_kbps as u32,
                bytes: target,
                too_small: video_kbps < floor,
            }
        }
        None => {
            let by_look = pixels * fps * bits_per_pixel(options.quality);
            let (mut most, mut sound, mut least) = (f64::MAX, 128.0, 50.0);
            if media.bytes > 0 {
                // A source already pressed hard has less in it than the frame could hold: the copy takes a part of
                // what it has, or it would come out larger.
                let own = media.bytes as f64 * 8.0 / duration / 1000.0;
                sound = f64::min(128.0, own * 0.25).max(24.0);
                let picture = if media.audio { own - sound } else { own };
                let smaller = (pixels / (f64::from(media.width) * f64::from(media.height)).max(1.0)).min(1.0);
                let share = 0.2 + 0.7 * f64::from(options.quality.clamp(1, 100)) / 100.0;
                most = picture * 1000.0 * share * smaller.powf(0.75);
                least = f64::min(50.0, picture * 0.9);
            }
            let video_kbps = (by_look.min(most) * options.codec.efficiency() / 1000.0).max(least).max(1.0);
            let audio_kbps = if audio { sound } else { 0.0 };
            Plan {
                video_kbps: video_kbps.round() as u32,
                audio_kbps: audio_kbps as u32,
                bytes: ((video_kbps + audio_kbps) * 1000.0 / 8.0 * duration) as u64,
                too_small: false,
            }
        }
    }
}

/// The part of a video that is read: all of it, or a sample for the comparison.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub start: f64,
    pub length: Option<f64>,
}

impl Span {
    pub const WHOLE: Self = Self { start: 0.0, length: None };
}

/// What is encoded.
#[derive(Clone, Copy)]
pub struct Work<'a> {
    pub source: &'a Path,
    /// The source as it is.
    pub media: &'a Media,
    /// Its pieces (ms) one after another; empty — the `span` of it.
    pub clips: &'a [(u64, u64)],
    pub span: Span,
    pub paint: Option<Paint<'a>>,
    pub options: Options,
    pub container: Export,
}

impl Tools {
    /// Encodes into `target` (which must not exist; an absolute path: with `paint` FFmpeg works in its folder).
    /// Reports progress 0..1; `cancel` stops it. Returns the encoder used and the size.
    pub fn compress(&self, work: &Work, target: &Path, progress: &dyn Fn(f32), cancel: &AtomicBool) -> io::Result<(&'static str, u64)> {
        self.compress_with(work, target, progress, cancel, None)
    }

    /// The same with one named encoder only (to check the software fallbacks on a PC with a graphics card).
    pub fn compress_with(
        &self,
        work: &Work,
        target: &Path,
        progress: &dyn Fn(f32),
        cancel: &AtomicBool,
        only: Option<&str>,
    ) -> io::Result<(&'static str, u64)> {
        if target.try_exists()? {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Файл уже существует"));
        }
        let (options, span) = (&work.options, work.span);
        let media = &if work.clips.is_empty() { *work.media } else { work.media.cut(work.clips) };
        let mut plan = plan(media, options);
        let length = if work.clips.is_empty() { span.length.unwrap_or(media.duration - span.start) } else { media.duration }.max(0.1);
        // Not over the asked size, or, going by the quality, not over the source.
        let exact = options.target_bytes.is_some();
        let goal = options.target_bytes.or((media.bytes > 0).then_some(media.bytes)).filter(|_| span.length.is_none());
        let encoders: Vec<_> = match only {
            Some(name) => options.codec.encoders().iter().copied().filter(|(encoder, _)| *encoder == name).collect(),
            None => options.codec.encoders().to_vec(),
        };
        // An earlier result that fits the target, kept while a larger rate is tried.
        let kept = target.with_extension("kept");
        let mut failure = None;
        for (encoder, flags) in encoders {
            // Encoding again when the file came out larger than asked, or much smaller (wasted quality): at most twice.
            for attempt in 0..3 {
                if cancel.load(Ordering::Relaxed) {
                    let _ = std::fs::remove_file(&kept);
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "Отменено"));
                }
                match self.encode(work, target, &plan, length, encoder, flags, progress, cancel) {
                    Ok(()) => {
                        let size = std::fs::metadata(target)?.len();
                        let Some(goal) = goal else { return Ok((encoder, size)) };
                        let fits = size as f64 <= goal as f64 * if exact { 1.02 } else { 1.0 };
                        let wasteful = exact && (size as f64) < goal as f64 * 0.9;
                        if fits && (!wasteful || attempt == 2) || !fits && (attempt == 2 || plan.video_kbps <= 30) {
                            // The last try is too large but a fitting one was kept: that one is the answer.
                            if !fits && kept.exists() {
                                std::fs::remove_file(target)?;
                                std::fs::rename(&kept, target)?;
                                return Ok((encoder, std::fs::metadata(target)?.len()));
                            }
                            let _ = std::fs::remove_file(&kept);
                            return Ok((encoder, size));
                        }
                        // Scale only the video part: the sound and the container stay the same size.
                        let fixed = f64::from(plan.audio_kbps) * 1000.0 / 8.0 * length;
                        let video_now = (size as f64 - fixed).max(1.0);
                        let video_goal = (goal as f64 * 0.97 - fixed).max(video_now * 0.2);
                        plan.video_kbps = ((f64::from(plan.video_kbps) * video_goal / video_now) as u32).max(30);
                        if fits {
                            let _ = std::fs::remove_file(&kept);
                            std::fs::rename(target, &kept)?;
                        } else {
                            std::fs::remove_file(target)?;
                        }
                    }
                    Err(error) => {
                        if target.exists() {
                            std::fs::remove_file(target)?;
                        }
                        let _ = std::fs::remove_file(&kept);
                        if error.kind() == io::ErrorKind::Interrupted {
                            return Err(error);
                        }
                        failure = Some(error);
                        break;
                    }
                }
            }
        }
        Err(failure.unwrap_or_else(|| io::Error::other("Нет подходящего кодировщика")))
    }

    #[allow(clippy::too_many_arguments)]
    fn encode(
        &self,
        work: &Work,
        target: &Path,
        plan: &Plan,
        length: f64,
        encoder: &str,
        flags: &[&str],
        progress: &dyn Fn(f32),
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        let Work { source, media, clips, span, paint, ref options, container } = *work;
        let (width, height) = even(options.width, options.height);
        let audio = options.audio && media.audio;
        let mut filters = if clips.is_empty() {
            format!("[0:v:0]{}", paint.map(|paint| format!("{},", paint.filters)).unwrap_or_default())
        } else {
            joined(clips, audio, paint)
        };
        filters.push_str(&format!("scale={width}:{height}:flags=lanczos[result]"));
        // The tag that Apple's players look for; Matroska has none.
        let flags = if container == Export::Mkv { flags.split(|flag| *flag == "-tag:v").next().unwrap_or(flags) } else { flags };
        let kbps = plan.video_kbps;
        let mut ffmpeg = command(&self.ffmpeg);
        if let Some(paint) = paint {
            ffmpeg.current_dir(paint.folder);
        }
        ffmpeg.args(["-nostdin", "-n", "-v", "error", "-nostats", "-progress", "pipe:1"]);
        if span.start > 0.0 {
            ffmpeg.args(["-ss", &format!("{:.3}", span.start)]);
        }
        ffmpeg.arg("-i").arg(source);
        if let Some(length) = span.length {
            ffmpeg.args(["-t", &format!("{length:.3}")]);
        }
        ffmpeg
            .args(["-filter_complex", &filters, "-map", "[result]"])
            .args(["-c:v", encoder])
            .args(flags)
            .args(["-b:v", &format!("{kbps}k")]);
        // A peak limit keeps the size even; SVT-AV1 accepts it only in its quality mode.
        if encoder != "libsvtav1" {
            ffmpeg.args(["-maxrate", &format!("{}k", kbps * 3 / 2), "-bufsize", &format!("{}k", kbps * 2)]);
        }
        if audio {
            let codec = if container == Export::Webm { "libopus" } else { "aac" };
            ffmpeg.args(["-map", if clips.is_empty() { "0:a:0?" } else { "[sound]" }, "-c:a", codec, "-b:a", &format!("{}k", plan.audio_kbps.max(24))]);
        }
        if matches!(container, Export::Mp4 | Export::Mov) {
            ffmpeg.args(["-movflags", "+faststart"]);
        }
        ffmpeg.args(["-f", container.muxer()]).arg(target);
        let mut child = ffmpeg.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("FFmpeg не отвечает"))?;
        let stderr = child.stderr.take();
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut stderr) = stderr {
                let _ = io::Read::read_to_string(&mut stderr, &mut text);
            }
            text
        });
        for line in BufReader::new(stdout).lines() {
            let line = line?;
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Отменено"));
            }
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok()) {
                progress((us / 1e6 / length).clamp(0.0, 1.0) as f32);
            }
        }
        let status = child.wait()?;
        let errors = errors.join().unwrap_or_default();
        if status.success() { Ok(()) } else { Err(io::Error::other(format!("{encoder}: {}", errors.trim()))) }
    }

    /// One frame in its full size, as the file shows it (rotation applied).
    pub fn frame_at(&self, path: &Path, time: f64) -> io::Result<image::RgbaImage> {
        let output = command(&self.ffmpeg)
            .args(["-nostdin", "-v", "error", "-ss", &format!("{:.3}", time.max(0.0)), "-i"])
            .arg(path)
            .args(["-map", "0:v:0", "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "pipe:1"])
            .stderr(Stdio::piped())
            .output()?;
        if !output.status.success() || output.stdout.is_empty() {
            return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_string()));
        }
        image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png).map(|picture| picture.into_rgba8()).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn media(duration: f64) -> Media {
        Media { width: 1920, height: 1080, duration, audio: true, fps: 30.0, bytes: 0 }
    }

    #[test]
    fn a_target_size_turns_into_a_bitrate_that_fits_it() {
        let options = Options { width: 1280, height: 720, codec: Codec::H264, target_bytes: Some(10_000_000), quality: 70, audio: true };
        let plan = plan(&media(60.0), &options);
        let bytes = f64::from(plan.video_kbps + plan.audio_kbps) * 1000.0 / 8.0 * 60.0;
        assert!(bytes <= 10_000_000.0 && bytes > 9_000_000.0, "{plan:?} → {bytes}");
        assert!(!plan.too_small);
        let tiny = Options { target_bytes: Some(300_000), ..options };
        assert!(super::plan(&media(60.0), &tiny).too_small);
    }

    #[test]
    fn quality_and_frame_size_raise_the_bitrate_and_better_codecs_lower_it() {
        let base = Options { width: 1920, height: 1080, codec: Codec::H264, target_bytes: None, quality: 60, audio: false };
        let m = media(10.0);
        let small = plan(&m, &Options { width: 1280, height: 720, ..base });
        let high = plan(&m, &Options { quality: 90, ..base });
        let av1 = plan(&m, &Options { codec: Codec::Av1, ..base });
        let normal = plan(&m, &base);
        assert!(small.video_kbps < normal.video_kbps && normal.video_kbps < high.video_kbps);
        assert!(av1.video_kbps < normal.video_kbps);
        assert_eq!(even(1281, 721), (1280, 720));
    }

    fn whole<'a>(source: &'a Path, media: &'a Media, options: Options) -> Work<'a> {
        Work { source, media, clips: &[], span: Span::WHOLE, paint: None, options, container: options.codec.container() }
    }

    /// A source that is small already never grows: neither by the plan nor in the file.
    #[test]
    fn a_small_source_comes_out_smaller_at_any_quality() {
        let pressed = Media { bytes: 1_500_000, ..media(10.0) };
        for quality in [1, 50, 100] {
            for codec in Codec::ALL {
                let options = Options { width: 1920, height: 1080, codec, target_bytes: None, quality, audio: true };
                let plan = plan(&pressed, &options);
                assert!(plan.bytes < pressed.bytes, "{codec:?}, {quality}: {plan:?}");
            }
        }
        let Some(tools) = Tools::discover() else {
            eprintln!("FFmpeg не найден — проверка пропущена");
            return;
        };
        let folder = std::env::temp_dir().join(format!("silentium-small-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let source = sample_clip(&tools, &folder);
        let small = folder.join("small.mp4");
        let cancel = AtomicBool::new(false);
        let options = Options { width: 1280, height: 720, codec: Codec::H264, target_bytes: Some(500_000), quality: 50, audio: true };
        tools.compress(&whole(&source, &tools.probe(&source).unwrap(), options), &small, &|_| {}, &cancel).unwrap();
        let media = tools.probe(&small).unwrap();
        // The whole of it, and two pieces of it: 3 s of 8.
        for (clips, name) in [(&[][..], "again.mp4"), (&[(0, 2000), (5000, 6000)][..], "cut.mp4")] {
            let out = folder.join(name);
            let work = Work { clips, ..whole(&small, &media, Options { target_bytes: None, ..options }) };
            let (_, bytes) = tools.compress(&work, &out, &|_| {}, &cancel).unwrap();
            let most = if clips.is_empty() { media.bytes } else { media.cut(clips).bytes };
            assert!(bytes < most, "{name}: {bytes} of {most}");
            let length = if clips.is_empty() { 8.0 } else { 3.0 };
            assert!((tools.probe(&out).unwrap().duration - length).abs() < 0.2, "{name}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// A clip with motion, fine detail and sound, made by FFmpeg itself.
    fn sample_clip(tools: &Tools, folder: &Path) -> PathBuf {
        let path = folder.join("source.mkv");
        let status = command(&tools.ffmpeg)
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30:duration=8"])
            .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=8", "-c:v", "ffv1", "-c:a", "flac"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        path
    }

    /// SSIM of `result` against `source` brought to the result's frame size (1 — the same picture).
    fn ssim(tools: &Tools, source: &Path, result: &Path, width: u32, height: u32) -> f64 {
        let output = command(&tools.ffmpeg)
            .args(["-nostdin", "-i"])
            .arg(result)
            .arg("-i")
            .arg(source)
            .args(["-lavfi", &format!("[1:v]scale={width}:{height}:flags=lanczos[ref];[0:v][ref]ssim"), "-f", "null", "-"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stderr);
        let all = text.split("All:").nth(1).expect("ssim output");
        all.split_whitespace().next().unwrap().parse().unwrap()
    }

    /// Real encoding: every codec reaches the asked size (±5 %) and frame, and the picture stays close to the source.
    /// Prints the numbers: `cargo test ... compress -- --nocapture`.
    #[test]
    fn every_codec_hits_the_target_size_and_keeps_the_picture() {
        let Some(tools) = Tools::discover() else {
            eprintln!("FFmpeg не найден — проверка пропущена");
            return;
        };
        let folder = std::env::temp_dir().join(format!("silentium-compress-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let source = sample_clip(&tools, &folder);
        let media = tools.probe(&source).unwrap();
        assert_eq!((media.width, media.height), (1280, 720));
        assert!((media.fps - 30.0).abs() < 0.01);
        let cancel = AtomicBool::new(false);
        for codec in Codec::ALL {
            for (width, height, target) in [(1280, 720, 1_500_000u64), (640, 360, 500_000)] {
                let options = Options { width, height, codec, target_bytes: Some(target), quality: 60, audio: true };
                let out = folder.join(format!("{codec:?}-{width}.{}", codec.extension()));
                let (encoder, bytes) = match tools.compress(&whole(&source, &media, options), &out, &|_| {}, &cancel) {
                    Ok(result) => result,
                    Err(error) if codec == Codec::Hevc => {
                        // H.265 has only hardware and Windows encoders; a PC without them cannot make it.
                        eprintln!("{codec:?}: нет кодировщика на этом ПК ({error})");
                        continue;
                    }
                    Err(error) => panic!("{codec:?}: {error}"),
                };
                let result = tools.probe(&out).unwrap();
                let error = (bytes as f64 / target as f64 - 1.0) * 100.0;
                let similarity = ssim(&tools, &source, &out, width, height);
                eprintln!("{codec:?} {width}×{height} {encoder}: {bytes} байт, цель {target} ({error:+.1} %), SSIM {similarity:.4}");
                assert_eq!((result.width, result.height), (width, height), "{codec:?}");
                assert!(result.audio, "{codec:?}: пропал звук");
                assert!(bytes as f64 <= target as f64 * 1.05, "{codec:?} {width}: {error:+.1} %");
                assert!(bytes as f64 >= target as f64 * 0.6, "{codec:?} {width}: слишком мало, {error:+.1} %");
                assert!(similarity > 0.85, "{codec:?} {width}: SSIM {similarity}");
            }
        }
        // The software encoders: what a PC without a suitable graphics card gets.
        for (codec, encoder) in [(Codec::H264, "libopenh264"), (Codec::Av1, "libsvtav1")] {
            let (width, height, target) = (640, 360, 500_000u64);
            let options = Options { width, height, codec, target_bytes: Some(target), quality: 60, audio: true };
            let out = folder.join(format!("{encoder}.{}", codec.extension()));
            let (_, bytes) = tools.compress_with(&whole(&source, &media, options), &out, &|_| {}, &cancel, Some(encoder)).unwrap();
            let error = (bytes as f64 / target as f64 - 1.0) * 100.0;
            let similarity = ssim(&tools, &source, &out, width, height);
            eprintln!("{codec:?} {width}×{height} {encoder}: {bytes} байт ({error:+.1} %), SSIM {similarity:.4}");
            assert!(bytes as f64 <= target as f64 * 1.05 && bytes as f64 >= target as f64 * 0.6, "{encoder}: {error:+.1} %");
            assert!(similarity > 0.85, "{encoder}: SSIM {similarity}");
        }
        // A sample for the comparison and one frame of it.
        let options = Options { width: 640, height: 360, codec: Codec::H264, target_bytes: None, quality: 40, audio: false };
        let out = folder.join("sample.mp4");
        let part = Work { span: Span { start: 2.0, length: Some(3.0) }, ..whole(&source, &media, options) };
        tools.compress(&part, &out, &|_| {}, &cancel).unwrap();
        let sample = tools.probe(&out).unwrap();
        assert!((sample.duration - 3.0).abs() < 0.2, "{}", sample.duration);
        assert!(!sample.audio);
        assert_eq!(tools.frame_at(&out, 1.5).unwrap().dimensions(), (640, 360));
        assert_eq!(tools.frame_at(&source, 3.5).unwrap().dimensions(), (1280, 720));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}