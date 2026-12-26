//! The colors of the edit: a filter and the sliders, the same as Pictora's (`core\editor`). They are worked out once
//! into a table; the player looks every frame up in it, and FFmpeg gets the same table for the saved file.

use std::fmt::Write;
use std::io;
use std::path::Path;

use rayon::prelude::*;
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::editor::adjust::{self, ColorPlan};
use crate::editor::doc::{Adjust, AdjustField, EditDoc};
use crate::editor::presets::PRESETS;
use crate::video::Media;

/// The table has this many steps of red, green and blue.
const SIDE: usize = 65;
const TABLE: &str = "colors.cube";
/// The player's frames are no larger than this (`Tools::video`).
const SHOWN: (f64, f64) = (1280.0, 720.0);

/// The sliders in the order they stand in, by groups: the light, the color, the rest.
pub const FIELDS: [(AdjustField, &str); 11] = [
    (AdjustField::Exposure, "Экспозиция"),
    (AdjustField::Brightness, "Яркость"),
    (AdjustField::Contrast, "Контраст"),
    (AdjustField::Highlights, "Светлые"),
    (AdjustField::Shadows, "Тени"),
    (AdjustField::Saturation, "Насыщенность"),
    (AdjustField::Vibrance, "Сочность"),
    (AdjustField::Warmth, "Теплота"),
    (AdjustField::Tint, "Оттенок"),
    (AdjustField::Sharpness, "Резкость"),
    (AdjustField::Vignette, "Виньетка"),
];

/// What the user chose; it holds for the whole video.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub adjust: Adjust,
    /// The place in `PRESETS`; 0 — no filter.
    pub filter: usize,
    pub strength: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self { adjust: Adjust::default(), filter: 0, strength: 1.0 }
    }
}

impl Look {
    fn plan(&self) -> ColorPlan {
        let preset = PRESETS.get(self.filter).map_or("", |preset| preset.id);
        ColorPlan::new(&EditDoc { adjust: self.adjust, preset: preset.into(), strength: self.strength, ..Default::default() })
    }

    pub fn is_neutral(&self) -> bool {
        self.plan().is_neutral()
    }
}

/// The frame with each of the filters, for their list.
pub fn samples(frame: &SharedPixelBuffer<Rgba8Pixel>) -> Vec<SharedPixelBuffer<Rgba8Pixel>> {
    (0..PRESETS.len())
        .map(|filter| {
            let plan = Look { filter, ..Default::default() }.plan();
            let Some(mut picture) = image::RgbaImage::from_raw(frame.width(), frame.height(), frame.as_bytes().to_vec()) else {
                return frame.clone();
            };
            adjust::apply(&plan, &mut picture);
            SharedPixelBuffer::clone_from_slice(picture.as_raw(), frame.width(), frame.height())
        })
        .collect()
}

/// A look worked out: ready for frames and for FFmpeg.
pub struct Grade {
    /// Red changes first, as in a .cube file.
    table: Vec<[f32; 3]>,
    vignette: f32,
    sharpness: f32,
}

impl Grade {
    /// None when the look changes nothing.
    pub fn new(look: &Look) -> Option<Self> {
        let mut plan = look.plan();
        if plan.is_neutral() {
            return None;
        }
        // These two depend on the place in the frame and stay out of the table.
        let vignette = std::mem::take(&mut plan.adjust.vignette);
        let sharpness = std::mem::take(&mut plan.adjust.sharpness);
        let value = |index: usize| index as f32 / (SIDE - 1) as f32;
        let table = (0..SIDE * SIDE * SIDE)
            .into_par_iter()
            .with_min_len(SIDE * SIDE)
            .map(|index| adjust::pixel(&plan, [value(index % SIDE), value(index / SIDE % SIDE), value(index / SIDE / SIDE)], 0.0))
            .collect();
        Some(Self { table, vignette, sharpness: sharpness * 1.5 })
    }

    /// The color of the table between its steps, as FFmpeg's `lut3d` takes it (tetrahedral).
    fn look_up(&self, pixel: [u8; 3]) -> [f32; 3] {
        let at = pixel.map(|value| f32::from(value) * ((SIDE - 1) as f32 / 255.0));
        let low = at.map(|value| value as usize);
        let [r, g, b] = [at[0] - low[0] as f32, at[1] - low[1] as f32, at[2] - low[2] as f32];
        let base = low[0] + (low[1] + low[2] * SIDE) * SIDE;
        // The last step has nothing after it (and needs nothing: its part is 0).
        let red = usize::from(low[0] < SIDE - 1);
        let green = if low[1] < SIDE - 1 { SIDE } else { 0 };
        let blue = if low[2] < SIDE - 1 { SIDE * SIDE } else { 0 };
        let (first, second, [most, middle, least]) = if r > g {
            if g > b {
                (red, red + green, [r, g, b])
            } else if r > b {
                (red, red + blue, [r, b, g])
            } else {
                (blue, red + blue, [b, r, g])
            }
        } else if b > g {
            (blue, green + blue, [b, g, r])
        } else if b > r {
            (green, green + blue, [g, b, r])
        } else {
            (green, red + green, [g, r, b])
        };
        let corners = [self.table[base], self.table[base + first], self.table[base + second], self.table[base + red + green + blue]];
        std::array::from_fn(|c| {
            corners[0][c] * (1.0 - most) + corners[1][c] * (most - middle) + corners[2][c] * (middle - least) + corners[3][c] * least
        })
    }

    /// Paints a frame of the player.
    pub fn apply(&self, frame: &mut SharedPixelBuffer<Rgba8Pixel>) {
        let (width, height) = (frame.width() as usize, frame.height() as usize);
        if width == 0 || height == 0 {
            return;
        }
        let (middle_x, middle_y) = (width as f32 / 2.0, height as f32 / 2.0);
        let corner = middle_x * middle_x + middle_y * middle_y;
        frame.make_mut_slice().par_chunks_mut(width).enumerate().for_each(|(y, row)| {
            let down = y as f32 + 0.5 - middle_y;
            // Neighbours are often the very same color.
            let mut known = ([0, 0, 0], self.look_up([0, 0, 0]));
            for (x, pixel) in row.iter_mut().enumerate() {
                let color = [pixel.r, pixel.g, pixel.b];
                if color != known.0 {
                    known = (color, self.look_up(color));
                }
                let mut color = known.1;
                if self.vignette != 0.0 {
                    let across = x as f32 + 0.5 - middle_x;
                    let shade = self.vignette.abs() * 0.75 * ((across * across + down * down) / corner).powf(1.3);
                    color = color.map(|value| if self.vignette < 0.0 { value * (1.0 - shade) } else { value + (1.0 - value) * shade });
                }
                let [r, g, b] = color.map(|value| (value * 255.0 + 0.5) as u8);
                (pixel.r, pixel.g, pixel.b) = (r, g, b);
            }
        });
        if self.sharpness > 0.0 {
            self.sharpen(frame);
        }
    }

    /// Each pixel goes away from the mean of the nine around it.
    fn sharpen(&self, frame: &mut SharedPixelBuffer<Rgba8Pixel>) {
        let (width, height) = (frame.width() as usize, frame.height() as usize);
        let source = frame.clone();
        let source = source.as_slice();
        frame.make_mut_slice().par_chunks_mut(width).enumerate().for_each(|(y, row)| {
            let rows = [y.saturating_sub(1), y, (y + 1).min(height - 1)].map(|y| &source[y * width..(y + 1) * width]);
            for (x, pixel) in row.iter_mut().enumerate() {
                let columns = [x.saturating_sub(1), x, (x + 1).min(width - 1)];
                let sharp = |part: fn(&Rgba8Pixel) -> u8| {
                    let sum: u32 = rows.iter().flat_map(|row| columns.map(|x| u32::from(part(&row[x])))).sum();
                    let own = f32::from(part(&rows[1][x]));
                    (own + (own - sum as f32 / 9.0) * self.sharpness + 0.5) as u8
                };
                (pixel.r, pixel.g, pixel.b) = (sharp(|p| p.r), sharp(|p| p.g), sharp(|p| p.b));
            }
        });
    }

    /// The same for FFmpeg: writes the table into `folder` and returns the filters for a stream of `media`'s frames.
    /// `see_through`: the format keeps transparency (GIF, WebP) and stays RGB.
    pub fn filters(&self, folder: &Path, media: &Media, see_through: bool) -> io::Result<String> {
        let mut cube = format!("LUT_3D_SIZE {SIDE}\n");
        for [r, g, b] in &self.table {
            let _ = writeln!(cube, "{r:.6} {g:.6} {b:.6}");
        }
        std::fs::write(folder.join(TABLE), cube)?;
        // 16 bits between the steps, so they don't round one after another.
        let (width, height, deep) = (media.width, media.height, if see_through { "gbrap16" } else { "gbrp16" });
        let mut filters = format!("format={deep},lut3d=file={TABLE}");
        if self.vignette != 0.0 {
            // One frame of the shade is worked out and laid over all of them. In the very format of the picture:
            // FFmpeg's way from gbrp16 to gbrap16 leaves black lines (9.1).
            let far = "((X+0.5-W/2)^2+(Y+0.5-H/2)^2)/(W*W/4+H*H/4)";
            let shade = format!("{:.6}*pow({far},1.3)", self.vignette.abs() * 0.75);
            let (value, mode) = if self.vignette < 0.0 { (format!("65535*(1-{shade})"), "multiply") } else { (format!("65535*{shade}"), "screen") };
            let _ = write!(
                filters,
                "[painted];nullsrc=s={width}x{height}:r=1,trim=end_frame=1,format={deep},geq=r='{value}':g='{value}':b='{value}'[shade];\
                 [painted][shade]blend=c0_mode={mode}:c1_mode={mode}:c2_mode={mode}:c3_mode=normal"
            );
        }
        if self.sharpness > 0.0 {
            // As wide on the full frame as the nine pixels are on the player's one.
            let larger = (f64::from(width) / SHOWN.0).max(f64::from(height) / SHOWN.1).max(1.0);
            let around = ((3.0 * larger - 1.0) / 2.0).round() as u32;
            let _ = write!(
                filters,
                ",split[sharp][soft];[soft]avgblur=sizeX={around}:planes=7[mean];[sharp][mean]mix=weights='{:.6} {:.6}':scale=1:planes=7",
                1.0 + self.sharpness,
                -self.sharpness
            );
        }
        filters.push_str(if see_through { ",format=rgba" } else { ",scale=out_color_matrix=bt709:out_range=tv,format=yuv420p" });
        Ok(filters)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::Command;

    use super::*;
    use crate::video::{Export, Paint, Tools};

    fn looks() -> Vec<Look> {
        let with = |change: fn(&mut Adjust)| {
            let mut look = Look::default();
            change(&mut look.adjust);
            look
        };
        vec![
            with(|adjust| (adjust.exposure, adjust.contrast, adjust.warmth) = (0.4, 0.3, 0.5)),
            with(|adjust| (adjust.highlights, adjust.shadows, adjust.saturation, adjust.tint) = (-0.7, 0.8, 0.6, -0.4)),
            with(|adjust| (adjust.vignette, adjust.brightness) = (-0.8, 0.1)),
            with(|adjust| (adjust.vignette, adjust.vibrance) = (0.6, 0.7)),
            with(|adjust| adjust.sharpness = 0.8),
            Look { filter: 1, strength: 0.7, ..Default::default() },
            Look { filter: PRESETS.len() - 1, ..with(|adjust| (adjust.sharpness, adjust.vignette) = (0.5, -0.5)) },
        ]
    }

    fn media(width: u32, height: u32) -> Media {
        Media { width, height, duration: 1.0, audio: false, fps: 30.0, bytes: 0 }
    }

    /// The very FFmpeg that Vision takes.
    fn ffmpeg() -> Option<PathBuf> {
        let found = Tools::places().into_iter().map(|place| place.join(r"bin\ffmpeg.exe")).find(|path| path.is_file());
        if found.is_none() {
            eprintln!("FFmpeg не найден — проверка пропущена");
        }
        found
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("vision-{name}-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// Every color in some place of the frame, next to unlike ones.
    fn colorful(width: u32, height: u32) -> SharedPixelBuffer<Rgba8Pixel> {
        let mut frame = SharedPixelBuffer::new(width, height);
        for (index, pixel) in frame.make_mut_slice().iter_mut().enumerate() {
            let (x, y) = (index as u32 % width, index as u32 / width);
            let part = |value: u32| (value % 256) as u8;
            *pixel = Rgba8Pixel { r: part(x * 255 / width), g: part(y * 255 / height), b: part((x / 8 * 37 + y / 8 * 91) % 256), a: 255 };
        }
        frame
    }

    #[test]
    fn nothing_changed_needs_no_table() {
        assert!(Look::default().is_neutral() && Grade::new(&Look::default()).is_none());
        // A filter of no strength is no filter.
        assert!(Look { filter: 1, strength: 0.0, ..Default::default() }.is_neutral());
    }

    /// The table against Pictora's own arithmetic, the pixel itself.
    #[test]
    fn the_table_gives_the_colors_of_the_editor() {
        for look in looks() {
            let mut plan = look.plan();
            (plan.adjust.vignette, plan.adjust.sharpness) = (0.0, 0.0);
            let Some(grade) = Grade::new(&look) else { panic!("{look:?} changes nothing") };
            let (mut sum, mut count) = (0.0, 0);
            for index in 0..18 * 18 * 18 {
                let pixel = [index % 18 * 15, index / 18 % 18 * 15, index / 324 * 15].map(|value: usize| value as u8);
                let exact = adjust::pixel(&plan, pixel.map(|value| f32::from(value) / 255.0), 0.0);
                for (a, b) in exact.iter().zip(grade.look_up(pixel)) {
                    let off = (a - b).abs() * 255.0;
                    assert!(off < 6.0, "{look:?}, {pixel:?}: {off:.1}");
                    (sum, count) = (sum + off, count + 1);
                }
            }
            assert!(sum / (count as f32) < 0.4, "{look:?}: {:.2} on average", sum / count as f32);
        }
    }

    /// What the player shows against what FFmpeg makes of the same frame.
    #[test]
    fn ffmpeg_paints_the_same_as_the_player() {
        let Some(ffmpeg) = ffmpeg() else { return };
        let (width, height) = (322, 182);
        let folder = folder("paint");
        let frame = colorful(width, height);
        std::fs::write(folder.join("frame.raw"), frame.as_bytes()).unwrap();
        for look in looks() {
            let grade = Grade::new(&look).unwrap();
            let mut shown = frame.clone();
            grade.apply(&mut shown);
            let filters = grade.filters(&folder, &media(width, height), true).unwrap();
            let output = Command::new(&ffmpeg)
                .current_dir(&folder)
                .args(["-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{width}x{height}"), "-i", "frame.raw"])
                .args(["-filter_complex", &format!("[0:v]{filters}[result]"), "-map", "[result]", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
                .output()
                .unwrap();
            assert!(output.status.success(), "{look:?}: {}, {}", output.status, String::from_utf8_lossy(&output.stderr));
            assert_eq!(output.stdout.len(), shown.as_bytes().len(), "{look:?}");
            for (index, (saved, seen)) in output.stdout.iter().zip(shown.as_bytes()).enumerate() {
                let (x, y) = (index / 4 % width as usize, index / 4 / width as usize);
                assert!(saved.abs_diff(*seen) <= 3, "{look:?}, {x}×{y}, part {}: {saved} and {seen}", index % 4);
            }
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The whole way: a video, its look, the saved file against the frame of the player.
    #[test]
    fn the_saved_video_looks_as_it_did_in_the_player() {
        let (Some(tools), Some(ffmpeg)) = (Tools::discover(), ffmpeg()) else { return };
        let folder = folder("graded");
        let source = folder.join("source.mp4");
        let status = Command::new(&ffmpeg)
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=1"])
            .args(["-vf", "gblur=sigma=3,format=yuv420p", "-c:v", "mpeg4", "-q:v", "1", "-an"])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());
        let media = tools.probe(&source).unwrap();
        for (index, look) in looks().iter().enumerate() {
            let grade = Grade::new(look).unwrap();
            // The other kind of formats — once with the shade and once with everything.
            let formats = [(Export::Mp4, false, 0.5), (Export::Webp, true, 0.0)];
            for (format, see_through, at) in formats.into_iter().take(if matches!(index, 2 | 6) { 2 } else { 1 }) {
                let target = folder.join(format!("saved-{index}.{}", format.extension()));
                let filters = grade.filters(&folder, &media, see_through).unwrap();
                let paint = Paint { filters: &filters, folder: &folder };
                tools.export_painted(&source, &target, &[(0, 1000)], format, false, 8000, Some(paint), &|_| {}, &std::sync::atomic::AtomicBool::new(false)).unwrap();
                let before = tools.frame_at(&source, at).unwrap();
                let mut shown = SharedPixelBuffer::clone_from_slice(before.as_raw(), before.width(), before.height());
                grade.apply(&mut shown);
                let saved = if see_through {
                    // FFmpeg can't look for a place in a WebP, even for the first one.
                    let output = Command::new(&ffmpeg).args(["-v", "error", "-i"]).arg(&target).args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"]).output();
                    image::RgbaImage::from_raw(before.width(), before.height(), output.unwrap().stdout).unwrap()
                } else {
                    tools.frame_at(&target, at).unwrap()
                };
                let off = saved.as_raw().iter().zip(shown.as_bytes()).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / saved.as_raw().len() as f64;
                assert!(off < 3.0, "{look:?}, {}: {off:.1}", format.extension());
            }
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}
