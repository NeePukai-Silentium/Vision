use std::io::{self, Read};
use std::path::Path;

use crate::subtitle_encoding;

#[derive(Default)]
pub struct Subtitles(Vec<Cue>);

struct Cue {
    start: u64,
    end: u64,
    text: String,
}

impl Subtitles {
    pub fn adjacent(path: &Path) -> Self {
        ["srt", "vtt"].into_iter().find_map(|extension| Self::open(&path.with_extension(extension)).ok()).unwrap_or_default()
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let mut bytes = Vec::new();
        file.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(io::Error::other("Файл субтитров слишком большой"));
        }
        let (source, _, _) = subtitle_encoding::decode(&bytes)?;
        let subtitles = Self::parse(&source);
        if subtitles.is_empty() {
            return Err(io::Error::other("В файле нет читаемых субтитров"));
        }
        Ok(subtitles)
    }

    fn parse(source: &str) -> Self {
        let mut cues = Vec::new();
        for block in source.split("\n\n") {
            let mut rows = block.lines().map(str::trim);
            let Some(timing) = rows.by_ref().find_map(|row| row.split_once("-->")) else { continue };
            let (start, end) = timing;
            let (Some(start), Some(end)) = (milliseconds(start), end.split_whitespace().next().and_then(milliseconds)) else { continue };
            if start >= end {
                continue;
            }
            let text = rows.collect::<Vec<_>>().join("\n");
            if !text.is_empty() {
                cues.push(Cue { start, end, text });
            }
        }
        cues.sort_by_key(|cue| cue.start);
        Self(cues)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn at(&self, seconds: f64) -> &str {
        let timestamp = (seconds * 1000.0).round() as u64;
        let split = self.0.partition_point(|cue| cue.start <= timestamp);
        split.checked_sub(1).and_then(|i| self.0.get(i)).filter(|cue| timestamp < cue.end).map_or("", |cue| cue.text.as_str())
    }
}

fn milliseconds(value: &str) -> Option<u64> {
    let (main, fraction) = value.trim().rsplit_once([',', '.'])?;
    if fraction.len() != 3 {
        return None;
    }
    let mut parts = main.rsplit(':');
    let seconds: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let hours: u64 = match parts.next() {
        Some(text) => text.parse().ok()?,
        None => 0,
    };
    if seconds >= 60 || minutes >= 60 || parts.next().is_some() {
        return None;
    }
    let fraction: u64 = fraction.parse().ok()?;
    hours.checked_mul(3600)?.checked_add(minutes * 60 + seconds)?.checked_mul(1000)?.checked_add(fraction)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn srt_and_vtt_cues_follow_media_time() {
        let cues = Subtitles::parse("1\n00:00:02,100 --> 00:00:03,000\nПривет!\n\n00:04.000 --> 00:05.000 align:start\nWorld");
        assert_eq!(cues.at(2.099), "");
        assert_eq!(cues.at(2.1), "Привет!");
        assert_eq!(cues.at(3.0), "");
        assert_eq!(cues.at(4.5), "World");
    }
}
