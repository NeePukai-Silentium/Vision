#![allow(dead_code)]

// Cargo.toml: serde with derive, serde_json, image (png).
pub mod compress;

use std::io::{self, BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What `Tools::sound` gives: samples a second, and channels.
pub const SOUND_RATE: u32 = 48_000;
pub const SOUND_CHANNELS: u16 = 2;

#[derive(Clone, Debug)]
pub struct Tools {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    ffplay: PathBuf,
}

#[derive(Clone, Copy, Debug)]
pub struct Media {
    /// The frame as it is shown (the rotation of phone videos applied).
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub audio: bool,
    /// Frames per second; 0 when unknown.
    pub fps: f64,
    /// The size of the file.
    pub bytes: u64,
}

impl Media {
    /// What these pieces (ms) of it are: shorter, and as much smaller.
    pub fn cut(&self, clips: &[(u64, u64)]) -> Self {
        let duration = clips.iter().map(|(start, end)| end.saturating_sub(*start)).sum::<u64>() as f64 / 1000.0;
        let part = if self.duration > 0.0 { (duration / self.duration).min(1.0) } else { 1.0 };
        Self { duration, bytes: (self.bytes as f64 * part) as u64, ..*self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Export {
    Mp4,
    Mov,
    Mkv,
    Webm,
    Gif,
    Webp,
}

impl Export {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::Mkv => "mkv",
            Self::Webm => "webm",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }

    /// The format a file of this name can be written in again; none for the ones we can't write.
    pub fn of(path: &Path) -> Option<Self> {
        Some(match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "mp4" | "m4v" => Self::Mp4,
            "mov" => Self::Mov,
            "mkv" => Self::Mkv,
            "webm" => Self::Webm,
            "gif" => Self::Gif,
            "webp" => Self::Webp,
            _ => return None,
        })
    }

    fn muxer(self) -> &'static str {
        if matches!(self, Self::Mkv) { "matroska" } else { self.extension() }
    }

    fn with_audio(self) -> bool {
        !matches!(self, Self::Gif | Self::Webp)
    }
}

#[derive(Deserialize)]
struct Report {
    streams: Vec<Stream>,
    format: Format,
}
#[derive(Deserialize)]
struct Format {
    duration: Option<String>,
}
#[derive(Deserialize)]
struct Stream {
    codec_type: String,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    disposition: Option<Disposition>,
    #[serde(default)]
    side_data_list: Vec<SideData>,
}
#[derive(Deserialize)]
struct Disposition {
    attached_pic: Option<u32>,
}
#[derive(Deserialize)]
struct SideData {
    rotation: Option<f64>,
}

/// How `export` paints the picture: FFmpeg filters for one stream, joined by commas, and the folder the files they name
/// lie in.
#[derive(Clone, Copy)]
pub struct Paint<'a> {
    pub filters: &'a str,
    pub folder: &'a Path,
}

/// The pieces (ms) of the first input joined one after another, then painted: the start of a `-filter_complex`, to be
/// ended with the last filters of the picture. With `audio` the sound comes out as `[sound]`.
fn joined(clips: &[(u64, u64)], audio: bool, paint: Option<Paint>) -> String {
    let mut filters = String::new();
    let mut labels = String::new();
    for (index, &(start, end)) in clips.iter().enumerate() {
        let (start, end) = (start as f64 / 1000.0, end as f64 / 1000.0);
        filters.push_str(&format!("[0:v:0]trim=start={start:.3}:end={end:.3},setpts=PTS-STARTPTS[v{index}];"));
        labels.push_str(&format!("[v{index}]"));
        if audio {
            filters.push_str(&format!("[0:a:0]atrim=start={start:.3}:end={end:.3},asetpts=PTS-STARTPTS[a{index}];"));
            labels.push_str(&format!("[a{index}]"));
        }
    }
    filters.push_str(&format!("{labels}concat=n={}:v=1:a={}[video]", clips.len(), u8::from(audio)));
    filters.push_str(if audio { "[sound];[video]" } else { ";[video]" });
    if let Some(paint) = paint {
        filters.push_str(paint.filters);
        filters.push(',');
    }
    filters
}

fn rate(text: Option<&str>) -> Option<f64> {
    let (top, bottom) = text?.split_once('/')?;
    let (top, bottom) = (top.parse::<f64>().ok()?, bottom.parse::<f64>().ok()?);
    (bottom > 0.0 && top > 0.0).then(|| top / bottom)
}

/// The filters that change the speed (0.25…2) and leave the pitch; none for 1.
fn tempo(speed: f64) -> Vec<String> {
    let mut filters = Vec::new();
    if (speed - 1.0).abs() > 0.001 {
        // atempo takes 0.5…2 at a time.
        let mut rest = speed;
        while rest < 0.5 {
            filters.push("atempo=0.5".to_string());
            rest /= 0.5;
        }
        filters.push(format!("atempo={rest:.4}"));
    }
    filters
}

/// The first line of `ffmpeg -version`: a release from 7.0 on («7.1.1-full_build», «n9.1-12-g79619c55e3») or a build of
/// the day («2026-12-07-git-…»).
fn is_new_enough(answer: &str) -> bool {
    let version = answer.strip_prefix("ffmpeg version ").unwrap_or_default().trim_start_matches('n');
    let digits: String = version.chars().take_while(char::is_ascii_digit).collect();
    match digits.parse::<u32>() {
        Ok(year @ 2000..) => year >= 2025,
        Ok(major) => major >= 7,
        Err(_) => false,
    }
}

impl Tools {
    pub fn from_dir(directory: &Path) -> Option<Self> {
        for bin in [directory.join("bin"), directory.to_path_buf()] {
            let tools = Self { ffmpeg: bin.join("ffmpeg.exe"), ffprobe: bin.join("ffprobe.exe"), ffplay: bin.join("ffplay.exe") };
            if tools.ffmpeg.is_file() && tools.ffprobe.is_file() {
                return Some(tools);
            }
        }
        None
    }

    /// The shared FFmpeg (`Shared\ffmpeg`): where the launcher installs it, next to the app's folder, or — run from
    /// the development tree (`_<App>\build\release\`) — the tree's own `Shared\ffmpeg`. Else the one the user has.
    pub fn discover() -> Option<Self> {
        Self::places().into_iter().find_map(|place| Self::from_dir(&place)).or_else(Self::on_path)
    }

    /// The programs may be removed while the app works.
    pub fn is_there(&self) -> bool {
        self.ffmpeg.is_file() && self.ffprobe.is_file()
    }

    /// The FFmpeg of this PC: the folders of `PATH`, where winget, Scoop, Chocolatey and a careful user put it. It has
    /// to be whole and new enough. No disk is searched.
    fn on_path() -> Option<Self> {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .filter(|folder| folder.is_absolute())
            .filter_map(|folder| {
                let [ffmpeg, ffprobe, ffplay] = ["ffmpeg.exe", "ffprobe.exe", "ffplay.exe"].map(|name| folder.join(name));
                (ffmpeg.is_file() && ffprobe.is_file() && ffplay.is_file()).then_some(Self { ffmpeg, ffprobe, ffplay })
            })
            .find(|tools| {
                let answer = command(&tools.ffmpeg).arg("-version").stdin(Stdio::null()).stderr(Stdio::null()).output();
                answer.is_ok_and(|answer| answer.status.success() && is_new_enough(&String::from_utf8_lossy(&answer.stdout)))
            })
    }

    /// The folders `discover` looks in, in order (shown to the user when none has it).
    pub fn places() -> Vec<PathBuf> {
        let mut places = Vec::new();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            places.push(PathBuf::from(local).join(r"Programs\Silentium\Shared\ffmpeg"));
        }
        // To check a PC without FFmpeg: the tree has one.
        if cfg!(feature = "dev") && std::env::var_os("SILENTIUM_NO_FFMPEG").is_some() {
            return places;
        }
        if let Ok(exe) = std::env::current_exe() {
            // Installed: <root>\<App>\<app>.exe next to <root>\Shared.
            if let Some(root) = exe.parent().and_then(Path::parent) {
                places.push(root.join(r"Shared\ffmpeg"));
            }
            // The development tree: the first folder up that has Core\ and Shared\ffmpeg.
            if let Some(tree) = exe.ancestors().skip(1).find(|dir| dir.join("Core").is_dir() && dir.join(r"Shared\ffmpeg").is_dir()) {
                places.push(tree.join(r"Shared\ffmpeg"));
            }
        }
        // A development build runs installed; the tree it was built from is known at build time.
        if cfg!(feature = "dev")
            && let Some(tree) = Path::new(env!("CARGO_MANIFEST_DIR")).parent().and_then(Path::parent)
        {
            places.push(tree.join(r"Shared\ffmpeg"));
        }
        places.dedup();
        places
    }

    /// Reads the programs from the disk before they are needed: the first start of each is the slow one.
    pub fn warm_up(&self) {
        for program in [&self.ffprobe, &self.ffmpeg] {
            let _ = command(program).arg("-version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }

    /// How loud the sound is along the whole file: `count` even parts, each 0 (silence) … 255 (the loudest place).
    pub fn loudness(&self, path: &Path, duration: f64, count: usize) -> io::Result<Vec<u8>> {
        const RATE: f64 = 8000.0;
        let mut child = Running(
            command(&self.ffmpeg)
                .args(["-nostdin", "-v", "error", "-i"])
                .arg(path)
                .args(["-map", "0:a:0", "-vn", "-sn", "-ac", "1", "-ar", "8000", "-f", "s16le", "pipe:1"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let mut stdout = child.0.stdout.take().ok_or_else(|| io::Error::other("FFmpeg не отвечает"))?;
        let mut peaks = vec![0u16; count.max(1)];
        let per_part = (duration.max(0.01) * RATE / peaks.len() as f64).max(1.0);
        let mut block = vec![0u8; 64 * 1024];
        let (mut sample, mut kept) = (0u64, 0usize);
        loop {
            let read = stdout.read(&mut block[kept..])?;
            if read == 0 {
                break;
            }
            let filled = kept + read;
            for pair in block[..filled & !1].chunks_exact(2) {
                let part = ((sample as f64 / per_part) as usize).min(peaks.len() - 1);
                peaks[part] = peaks[part].max(i16::from_le_bytes([pair[0], pair[1]]).unsigned_abs());
                sample += 1;
            }
            kept = filled & 1;
            block[0] = block[filled - kept];
        }
        // One loud click must not flatten the rest: the full height is what only every fiftieth part exceeds.
        let mut sorted = peaks.clone();
        sorted.sort_unstable();
        let loud = f64::from(sorted[(sorted.len() - 1) * 98 / 100].max(600));
        // The root lifts the quiet places, as the ear hears them.
        Ok(peaks.into_iter().map(|peak| ((f64::from(peak) / loud).min(1.0).sqrt() * 255.0) as u8).collect())
    }

    pub fn probe(&self, path: &Path) -> io::Result<Media> {
        let output = command(&self.ffprobe).args(["-v", "error", "-show_streams", "-show_format", "-of", "json"]).arg(path).output()?;
        if !output.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim()));
        }
        let report: Report = serde_json::from_slice(&output.stdout)?;
        let video = report
            .streams
            .iter()
            .find(|stream| stream.codec_type == "video" && stream.disposition.as_ref().and_then(|item| item.attached_pic) != Some(1))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Нет видеодорожки"))?;
        let (mut width, mut height) = (video.width.unwrap_or(0), video.height.unwrap_or(0));
        let rotation = video.side_data_list.iter().find_map(|data| data.rotation).unwrap_or(0.0);
        if (rotation.abs() - 90.0).abs() < 1.0 || (rotation.abs() - 270.0).abs() < 1.0 {
            std::mem::swap(&mut width, &mut height);
        }
        let fps = rate(video.avg_frame_rate.as_deref()).or_else(|| rate(video.r_frame_rate.as_deref())).filter(|f| *f < 1000.0).unwrap_or(0.0);
        if width == 0 || height == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Неизвестный размер кадра"));
        }
        Ok(Media {
            width,
            height,
            duration: report
                .format
                .duration
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                .unwrap_or(0.0),
            audio: report.streams.iter().any(|stream| stream.codec_type == "audio"),
            fps,
            bytes: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        })
    }

    /// «Сведения»: container, codecs, frame, bitrate — lines for the info window.
    pub fn describe(&self, path: &Path, media: &Media) -> io::Result<Vec<(String, String)>> {
        #[derive(Deserialize)]
        struct Report {
            streams: Vec<Stream>,
            format: Format,
        }
        #[derive(Deserialize)]
        struct Format {
            format_long_name: Option<String>,
            bit_rate: Option<String>,
        }
        #[derive(Deserialize)]
        struct Stream {
            codec_type: String,
            codec_long_name: Option<String>,
            codec_name: Option<String>,
            pix_fmt: Option<String>,
            channels: Option<u32>,
            sample_rate: Option<String>,
            #[serde(default)]
            tags: std::collections::BTreeMap<String, String>,
        }
        let output = command(&self.ffprobe).args(["-v", "error", "-show_streams", "-show_format", "-of", "json"]).arg(path).output()?;
        if !output.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim()));
        }
        let report: Report = serde_json::from_slice(&output.stdout)?;
        let codec = |stream: &Stream| stream.codec_long_name.clone().or_else(|| stream.codec_name.clone()).unwrap_or_else(|| "?".into());
        let mut lines = vec![("Файл".to_string(), path.file_name().unwrap_or_default().to_string_lossy().into_owned())];
        if let Some(name) = report.format.format_long_name {
            lines.push(("Контейнер".into(), name));
        }
        let mut frame = format!("{} × {}", media.width, media.height);
        if media.fps > 0.0 {
            frame += &format!(" · {:.3} к/с", media.fps).replace(".000", "").replace('.', ",");
        }
        lines.push(("Кадр".into(), frame));
        for stream in &report.streams {
            match stream.codec_type.as_str() {
                "video" => lines.push(("Видео".into(), format!("{}{}", codec(stream), stream.pix_fmt.as_deref().map(|p| format!(" · {p}")).unwrap_or_default()))),
                "audio" => {
                    let language = stream.tags.get("language").map(|l| format!(" · {l}")).unwrap_or_default();
                    let channels = stream.channels.map(|c| format!(" · {c} кан.")).unwrap_or_default();
                    let rate = stream.sample_rate.as_deref().map(|r| format!(" · {r} Гц")).unwrap_or_default();
                    lines.push(("Звук".into(), format!("{}{channels}{rate}{language}", codec(stream))));
                }
                "subtitle" => {
                    let language = stream.tags.get("language").map(|l| format!(" · {l}")).unwrap_or_default();
                    lines.push(("Субтитры".into(), format!("{}{language}", codec(stream))));
                }
                _ => {}
            }
        }
        if let Some(rate) = report.format.bit_rate.and_then(|r| r.parse::<f64>().ok()) {
            lines.push(("Битрейт".into(), format!("{:.0} кбит/с", rate / 1000.0)));
        }
        lines.push(("Размер".into(), format!("{:.1} МБ", media.bytes as f64 / 1_000_000.0).replace('.', ",")));
        Ok(lines)
    }
    /// Frames from `time` on, at `fps` frames per second of the source (≤ 60), scaled to fit 1280 × 720, as RGBA.
    /// `still`: only the first frame. FFmpeg's messages go to `FramePipe::errors`.
    pub fn video(&self, path: &Path, time: f64, media: Media, still: bool) -> io::Result<FramePipe> {
        self.video_scaled(path, time, media, still, (1280, 720), 60.0)
    }

    /// Bounds the decoded output before sending it to the UI or a thumbnail worker.
    pub fn video_scaled(&self, path: &Path, time: f64, media: Media, still: bool, bounds: (u32, u32), max_fps: f64) -> io::Result<FramePipe> {
        let scale = (f64::from(bounds.0) / f64::from(media.width)).min(f64::from(bounds.1) / f64::from(media.height)).min(1.0);
        let width = (f64::from(media.width) * scale).round().max(1.0) as u32;
        let height = (f64::from(media.height) * scale).round().max(1.0) as u32;
        let fps = Self::frame_rate(media).min(max_fps);
        let scale = format!("scale={width}:{height},setsar=1");
        let filter = if still { scale } else { format!("fps={fps},{scale}") };
        let mut ffmpeg = command(&self.ffmpeg);
        ffmpeg
            .args(["-nostdin", "-v", "error", "-ss", &format!("{time:.3}"), "-i"])
            .arg(path)
            .args(["-map", "0:V:0", "-an", "-sn", "-vf", &filter, "-pix_fmt", "rgba", "-f", "rawvideo"]);
        if still {
            ffmpeg.args(["-frames:v", "1"]);
        }
        let mut child = ffmpeg.arg("pipe:1").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let mut stdout = child.stdout.take().ok_or_else(|| io::Error::other("FFmpeg не вернул поток кадров"))?;
        let errors = Arc::new(Mutex::new(String::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let errors = errors.clone();
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = stderr.read_to_string(&mut text);
                if let Ok(mut errors) = errors.lock() {
                    *errors = last_lines(&text, 3);
                }
            });
        }
        let (sender, frames) = mpsc::sync_channel(4);
        std::thread::spawn(move || {
            loop {
                let mut frame = vec![0; width as usize * height as usize * 4];
                if stdout.read_exact(&mut frame).is_err() || sender.send(frame).is_err() {
                    break;
                }
            }
        });
        Ok(FramePipe { _process: Running(child), frames, width, height, fps, errors })
    }

    /// A small picture of the place `time` (the seek bar's hints): the key frame at or before it, `width` wide, as
    /// RGBA with its size. Only key frames are decoded, so it is quick even in long films.
    pub fn keyframe(&self, path: &Path, time: f64, media: Media, width: u32) -> io::Result<(Vec<u8>, u32, u32)> {
        let width = width.min(media.width).max(2) & !1;
        let height = ((f64::from(media.height) * f64::from(width) / f64::from(media.width)).round() as u32).max(2) & !1;
        let output = command(&self.ffmpeg)
            .args(["-nostdin", "-v", "error", "-skip_frame", "nokey", "-ss", &format!("{:.3}", time.max(0.0)), "-i"])
            .arg(path)
            .args(["-map", "0:V:0", "-an", "-sn", "-frames:v", "1", "-vf", &format!("scale={width}:{height},setsar=1"), "-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"])
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()?;
        let size = width as usize * height as usize * 4;
        if !output.status.success() || output.stdout.len() < size {
            return Err(io::Error::other(last_lines(&String::from_utf8_lossy(&output.stderr), 2)));
        }
        let mut pixels = output.stdout;
        pixels.truncate(size);
        Ok((pixels, width, height))
    }

    /// The frame rate the player shows: the source's, no more than 60; 30 when the file doesn't say.
    pub fn frame_rate(media: Media) -> f64 {
        if media.fps > 1.0 { media.fps.min(60.0) } else { 30.0 }
    }

    /// The sound from `time` on through ffplay: `volume` 0…200 %, `speed` 0.25…2 (the pitch stays).
    pub fn audio(&self, path: &Path, time: f64, volume: u32, speed: f64) -> io::Result<Running> {
        let mut filters = tempo(speed);
        filters.push(format!("volume={:.2}", f64::from(volume.min(200)) / 100.0));
        command(&self.ffplay)
            .args(["-v", "error", "-nodisp", "-autoexit", "-vn", "-sn", "-ss", &format!("{time:.3}"), "-af", &filters.join(",")])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Running)
    }

    /// The same sound as samples (f32, `SOUND_RATE`, `SOUND_CHANNELS`), for a program that plays it itself.
    pub fn sound(&self, path: &Path, time: f64, speed: f64) -> io::Result<(Running, ChildStdout)> {
        let mut ffmpeg = command(&self.ffmpeg);
        ffmpeg.args(["-nostdin", "-v", "error", "-ss", &format!("{time:.3}"), "-i"]).arg(path).args(["-map", "0:a:0", "-vn", "-sn"]);
        let filters = tempo(speed);
        if !filters.is_empty() {
            ffmpeg.args(["-af", &filters.join(",")]);
        }
        let mut child = ffmpeg
            .args(["-ar", &SOUND_RATE.to_string(), "-ac", &SOUND_CHANNELS.to_string(), "-f", "f32le", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = child.stdout.take().ok_or_else(|| io::Error::other("FFmpeg не вернул звук"))?;
        Ok((Running(child), output))
    }

    /// Writes the pieces `clips` (milliseconds) one after another; `kbps`: the bitrate of the picture where the format has one.
    pub fn export(&self, source: &Path, target: &Path, clips: &[(u64, u64)], format: Export, source_audio: bool, kbps: u32) -> io::Result<()> {
        self.export_painted(source, target, clips, format, source_audio, kbps, None, &|_| {}, &AtomicBool::new(false))
    }

    /// The same with the picture changed by `paint`; `progress` is told 0..1, `cancel` stops it. The paths must be absolute: FFmpeg works in the folder of `paint`.
    #[allow(clippy::too_many_arguments)]
    pub fn export_painted(
        &self,
        source: &Path,
        target: &Path,
        clips: &[(u64, u64)],
        format: Export,
        source_audio: bool,
        kbps: u32,
        paint: Option<Paint>,
        progress: &dyn Fn(f32),
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        if target.try_exists()? {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Файл экспорта уже существует"));
        }
        if clips.is_empty() || clips.len() > 128 || clips.iter().any(|(start, end)| start >= end) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Некорректные отрезки для экспорта"));
        }
        let audio = source_audio && format.with_audio();
        let mut filters = joined(clips, audio, paint);
        let length = clips.iter().map(|(start, end)| end - start).sum::<u64>() as f64 / 1000.0;
        filters.push_str(match format {
            Export::Gif => "fps=15,scale=w='min(iw,640)':h=-1:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse[result]",
            Export::Webp => "fps=15,scale=w='min(iw,640)':h=-1:flags=lanczos[result]",
            _ => "scale=w='max(2,trunc(iw/2)*2)':h='max(2,trunc(ih/2)*2)'[result]",
        });

        let encoders: &[&[&str]] = match format {
            Export::Mp4 | Export::Mov | Export::Mkv => &[
                &["-c:v", "h264_nvenc", "-pix_fmt", "nv12"],
                &["-c:v", "h264_qsv", "-pix_fmt", "nv12"],
                &["-c:v", "h264_amf", "-pix_fmt", "nv12"],
                &["-c:v", "h264_mf", "-pix_fmt", "nv12"],
                &["-c:v", "libopenh264", "-pix_fmt", "yuv420p"],
            ],
            Export::Webm => &[&["-c:v", "libvpx-vp9", "-crf", "32", "-b:v", "0"]],
            Export::Gif => &[&[]],
            Export::Webp => &[&["-c:v", "libwebp_anim", "-lossless", "1", "-loop", "0"]],
        };
        let mut failure = None;
        for encoder in encoders {
            match self.encode_export(source, target, format, audio, &filters, encoder, kbps, paint.map(|paint| paint.folder), length, progress, cancel) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    if target.exists() {
                        std::fs::remove_file(target)?;
                    }
                    if cancel.load(Ordering::Relaxed) {
                        return Err(error);
                    }
                    failure = Some(error);
                }
            }
        }
        Err(failure.unwrap_or_else(|| io::Error::other("Не найден кодировщик")))
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_export(
        &self,
        source: &Path,
        target: &Path,
        format: Export,
        audio: bool,
        filters: &str,
        encoder: &[&str],
        kbps: u32,
        folder: Option<&Path>,
        length: f64,
        progress: &dyn Fn(f32),
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        let mut ffmpeg = command(&self.ffmpeg);
        if let Some(folder) = folder {
            ffmpeg.current_dir(folder);
        }
        ffmpeg
            .args(["-nostdin", "-n", "-v", "error", "-nostats", "-progress", "pipe:1", "-i"])
            .arg(source)
            .args(["-filter_complex", filters, "-map", "[result]"])
            .args(encoder);
        if matches!(format, Export::Mp4 | Export::Mov | Export::Mkv) {
            ffmpeg.args(["-b:v", &format!("{kbps}k"), "-maxrate", &format!("{}k", kbps * 2), "-bufsize", &format!("{}k", kbps * 2)]);
        }
        if matches!(format, Export::Mp4 | Export::Mov) {
            ffmpeg.args(["-movflags", "+faststart"]);
        }
        if audio {
            let codec = if matches!(format, Export::Webm) { "libopus" } else { "aac" };
            ffmpeg.args(["-map", "[sound]", "-c:a", codec, "-b:a", "192k"]);
        }
        ffmpeg.args(["-f", format.muxer()]).arg(target).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut process = Running(ffmpeg.spawn()?);
        let written = Arc::new(AtomicU64::new(0));
        if let Some(report) = process.0.stdout.take() {
            let written = written.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(report).lines().map_while(Result::ok) {
                    if let Some(time) = line.strip_prefix("out_time_us=").and_then(|value| value.trim().parse().ok()) {
                        written.store(time, Ordering::Relaxed);
                    }
                }
            });
        }
        let mut messages = process.0.stderr.take().ok_or_else(|| io::Error::other("FFmpeg не дал вывода"))?;
        let messages = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = messages.read_to_end(&mut text);
            text
        });
        let status = loop {
            if let Some(status) = process.0.try_wait()? {
                break status;
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Остановлено"));
            }
            progress((written.load(Ordering::Relaxed) as f64 / 1e6 / length.max(0.1)).clamp(0.0, 1.0) as f32);
            std::thread::sleep(Duration::from_millis(20));
        };
        if status.success() {
            return Ok(());
        }
        Err(io::Error::other(String::from_utf8_lossy(&messages.join().unwrap_or_default()).trim()))
    }
}

pub struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct FramePipe {
    _process: Running,
    pub frames: Receiver<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    /// Frames per second of the stream.
    pub fps: f64,
    /// FFmpeg's last messages, once it has finished (empty while it runs or when it said nothing).
    pub errors: Arc<Mutex<String>>,
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    lines[lines.len().saturating_sub(count)..].join(" · ")
}

pub(crate) fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_old_ffmpeg_is_left_alone() {
        for good in ["7.1.1-full_build-www.gyan.dev", "n9.1-12-g79619c55e3-20261207", "2026-12-07-git-1234567-full_build"] {
            assert!(super::is_new_enough(&format!("ffmpeg version {good} Copyright (c) 2000-2026")), "{good}");
        }
        for bad in ["4.4.1-essentials_build", "n6.1", "2023-01-01-git-1", "N-109000-gabcdef"] {
            assert!(!super::is_new_enough(&format!("ffmpeg version {bad} Copyright")), "{bad}");
        }
    }
}
