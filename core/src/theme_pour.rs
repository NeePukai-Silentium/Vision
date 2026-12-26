//! Flat theme pours following the same silhouette in the backdrop and the widgets.

use std::{f32::consts::PI, fmt::Write};

use slint::{Model, ModelRc, VecModel};

use crate::Theme;

struct Frame {
    time: f32,
    edge: [f32; 6],
    drop: f32,
    hole: f32,
}

// Heights are measured down from the top of the window.
const FRAMES: [Frame; 8] = [
    Frame { time: 0.00, edge: [1.20; 6], drop: 0.00, hole: 0.00 },
    Frame { time: 0.12, edge: [1.16; 6], drop: 0.13, hole: 0.00 },
    Frame { time: 0.25, edge: [0.92, 0.96, 1.04, 1.16, 1.19, 1.20], drop: 0.23, hole: 0.00 },
    Frame { time: 0.43, edge: [0.49, 0.32, 0.60, 0.81, 0.78, 0.53], drop: 0.00, hole: 0.00 },
    Frame { time: 0.57, edge: [0.24, 0.08, 0.29, 0.52, 0.34, 0.03], drop: 0.00, hole: 0.22 },
    Frame { time: 0.73, edge: [0.06, -0.06, 0.02, 0.19, -0.05, -0.12], drop: 0.00, hole: 0.20 },
    Frame { time: 0.87, edge: [-0.10; 6], drop: 0.00, hole: 0.12 },
    Frame { time: 1.00, edge: [-0.12; 6], drop: 0.00, hole: 0.00 },
];

pub(super) fn sine_ease(t: f32) -> f32 {
    (1.0 - (t.clamp(0.0, 1.0) * PI).cos()) * 0.5
}

/// The pour as `Theme.wave-mix` of core/ui/theme.slint sees it: keep in step with it.
pub(super) struct Front {
    mode: i32,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    levels: Vec<f32>,
    pixel: f32,
    drop: [f32; 3],
    hole: [f32; 3],
}

impl Front {
    pub(super) fn of(theme: &Theme<'_>) -> Self {
        Self {
            mode: theme.get_pour_mode(),
            left: theme.get_pour_left(),
            top: theme.get_pour_top(),
            width: theme.get_pour_width().max(1.0),
            height: theme.get_pour_height(),
            levels: theme.get_pour_levels().iter().collect(),
            pixel: theme.get_pixel(),
            drop: [theme.get_wave_x(), theme.get_wave_y(), theme.get_pour_drop_radius()],
            hole: [theme.get_pour_hole_x(), theme.get_pour_hole_y(), theme.get_pour_hole_radius()],
        }
    }

    fn edge(&self, x: f32) -> f32 {
        let last = self.levels.len().saturating_sub(1).max(1);
        let along = ((x - self.left) / self.width).clamp(0.0, 1.0) * last as f32;
        let index = (along as usize).min(last - 1);
        let t = along - index as f32;
        let blend = match self.mode {
            3.. => t,
            2 => sine_ease(t),
            _ => t * t * (3.0 - 2.0 * t),
        };
        let level = |index: usize| self.levels.get(index).copied().unwrap_or(1.0);
        self.top + self.height * (level(index) * (1.0 - blend) + level(index + 1) * blend)
    }

    /// 0 … 1: how far the new theme has reached (x, y).
    pub(super) fn mix(&self, x: f32, y: f32) -> f32 {
        let inside = |[cx, cy, radius]: [f32; 3]| radius - ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
        let mut front = y - self.edge(x);
        if self.drop[2] > 0.0 {
            front = front.max(inside(self.drop));
        }
        let wet = (front / self.pixel + 0.5).clamp(0.0, 1.0);
        if self.hole[2] > 0.0 { wet * (0.5 - inside(self.hole) / self.pixel).clamp(0.0, 1.0) } else { wet }
    }
}

pub(super) fn draw(theme: &Theme<'_>, area: [f32; 4], progress: f32) {
    let [left, top, width, height] = area;
    let mode = theme.get_pour_mode();
    let trig = mode == 2;
    let p = progress.clamp(0.0, 1.0);
    let to = FRAMES.iter().position(|frame| p < frame.time).unwrap_or(FRAMES.len() - 1);
    let (a, b) = (&FRAMES[to - 1], &FRAMES[to]);
    let elapsed = (p - a.time) / (b.time - a.time);
    let t = if trig { sine_ease(elapsed) } else { elapsed * elapsed * (3.0 - 2.0 * elapsed) };
    let angle = elapsed * PI;
    let outgoing = (angle.sin() + 0.5 * (2.0 * angle).sin()) / (2.0 * PI);
    let incoming = (-angle.sin() + 0.5 * (2.0 * angle).sin()) / (2.0 * PI);
    let sample = |value: &dyn Fn(&Frame) -> f32| {
        let start = value(a);
        let end = value(b);
        let mut current = start + (end - start) * t;
        if trig {
            // Adjacent intervals share their endpoint velocity. A crest that is still rising
            // keeps moving through a keyframe without pausing there.
            let velocity = |index: usize| {
                if index == 0 || index == FRAMES.len() - 1 {
                    return 0.0;
                }
                let [left, center, right] = [&FRAMES[index - 1], &FRAMES[index], &FRAMES[index + 1]];
                let slope_before = (value(center) - value(left)) / (center.time - left.time);
                let slope_after = (value(right) - value(center)) / (right.time - center.time);
                if slope_before * slope_after <= 0.0 {
                    return 0.0;
                }
                2.0 * slope_before * slope_after / (slope_before + slope_after)
            };
            current += (b.time - a.time) * (outgoing * velocity(to - 1) + incoming * velocity(to));
        }
        current
    };
    let (edge, drop, hole): (Vec<f32>, _, _) = if mode == 3 {
        let edge = (0..a.edge.len())
            .map(|i| {
                let x = i as f32 / (a.edge.len() - 1) as f32;
                1.30 - p * 1.60 + (0.5 - x) * 0.45 + (x * PI - p * PI).sin() * 0.065
            })
            .collect();
        (edge, 0.0, 0.0)
    } else if mode >= 4 {
        let edge = (0..=32)
            .map(|i| {
                let x = i as f32 / 32.0;
                // The filling originates at the bottom left. Each mode keeps the same
                // sampled front for the window, its border and the widget palette.
                match mode {
                    4 => {
                        let radius = p * 1.47;
                        1.0 - (radius * radius - x * x).max(0.0).sqrt() + (x - radius).max(0.0)
                    }
                    5 => 1.04 - p * 2.08 + (x * 4.0).floor() / 4.0 * 0.86,
                    6 => 1.06 - p * 2.05 + x * 0.58 + (x * 5.0 * PI - p * 4.0).sin() * 0.13 * (p * PI).sin() * x,
                    7 => 1.02 - p * 2.15 + x.powf(0.55 + 1.4 * p) * 0.94,
                    _ => 1.07 - p * 2.15 + 0.82 * x + (x * 3.0 * PI).sin().abs() * 0.22 * (p * PI).sin() * x,
                }
            })
            .collect();
        (edge, 0.0, 0.0)
    } else {
        let edge = (0..a.edge.len()).map(|i| sample(&|frame| frame.edge[i])).collect();
        (edge, sample(&|frame| frame.drop).max(0.0) * height, sample(&|frame| frame.hole).max(0.0) * height)
    };
    let hole_x = width * 0.61;
    let hole_y = height * 0.27;

    theme.set_pour_left(left);
    theme.set_pour_top(top);
    theme.set_pour_width(width);
    theme.set_pour_height(height);
    theme.set_pour_levels(ModelRc::new(VecModel::from(edge.clone())));
    theme.set_pour_drop_radius(drop);
    theme.set_pour_hole_radius(hole);
    theme.set_pour_hole_x(left + hole_x);
    theme.set_pour_hole_y(top + hole_y);

    let step = width / (edge.len() - 1) as f32;
    let mut path = format!("M 0 {} ", edge[0] * height);
    for (index, pair) in edge.windows(2).enumerate() {
        let x = index as f32 * step;
        let ya = pair[0] * height;
        let yb = pair[1] * height;
        if mode >= 3 {
            let _ = write!(path, "L {:.2} {:.2} ", x + step, yb);
        } else if trig {
            let samples = (step / 8.0).ceil().max(2.0) as usize;
            for sample in 1..=samples {
                let u = sample as f32 / samples as f32;
                let _ = write!(path, "L {:.2} {:.2} ", x + step * u, ya + (yb - ya) * sine_ease(u));
            }
        } else {
            // The horizontal control points make X linear in the Bézier parameter.
            let _ = write!(path, "C {} {} {} {} {} {} ", x + step / 3.0, ya, x + step * 2.0 / 3.0, yb, x + step, yb);
        }
    }
    // Close below all keyframes, including frames where the front is outside the window.
    let bottom = height * 1.3;
    let _ = write!(path, "L {width} {bottom} L 0 {bottom} Z ");
    add_circle(&mut path, theme.get_wave_x() - left, theme.get_wave_y() - top, drop);
    let mut hole_path = String::new();
    add_circle(&mut hole_path, hole_x, hole_y, hole);
    theme.set_pour_fill_path(path.into());
    theme.set_pour_hole_path(hole_path.into());

    let wave_x = theme.get_wave_x() - left;
    let wave_y = theme.get_wave_y() - top;
    let in_circle = |x: f32, y: f32, cx: f32, cy: f32, radius: f32| radius > 0.0 && (x - cx).powi(2) + (y - cy).powi(2) <= radius * radius;
    let wet = |[x, y]: [f32; 2]| {
        let column = (x / step).clamp(0.0, (edge.len() - 1) as f32);
        let index = (column.floor() as usize).min(edge.len() - 2);
        let fraction = column - index as f32;
        let blend = if mode >= 3 {
            fraction
        } else if trig {
            // Interpolate the same straight segments used by the filled path.
            let samples = (step / 8.0).ceil().max(2.0);
            let lower = (fraction * samples).floor().min(samples - 1.0);
            let a = sine_ease(lower / samples);
            let b = sine_ease((lower + 1.0) / samples);
            a + (b - a) * (fraction * samples - lower)
        } else {
            fraction * fraction * (3.0 - 2.0 * fraction)
        };
        let front = (edge[index] + (edge[index + 1] - edge[index]) * blend) * height;
        (y >= front || in_circle(x, y, wave_x, wave_y, drop)) && !in_circle(x, y, hole_x, hole_y, hole)
    };
    let radius = if left > 0.0 { theme.get_radius() } else { 0.0 };
    let [dry_border, wet_border] = split_border(width, height, theme.get_hairline(), radius, wet);
    theme.set_pour_dry_border(dry_border.into());
    theme.set_pour_wet_border(wet_border.into());
}

/// Split the rounded outline at its intersections with the filled region.
fn split_border(width: f32, height: f32, stroke: f32, radius: f32, wet: impl Fn([f32; 2]) -> bool) -> [String; 2] {
    let mut paths = [String::new(), String::new()];
    if width <= stroke || height <= stroke {
        return paths;
    }
    let inset = stroke * 0.5;
    let (left, top, right, bottom) = (inset, inset, width - inset, height - inset);
    let radius = (radius - inset).clamp(0.0, (width.min(height) - stroke) * 0.5);
    let mut points = Vec::new();
    if radius == 0.0 {
        points.extend([[left, top], [right, top], [right, bottom], [left, bottom]]);
    } else {
        for (index, [x, y]) in [
            [right - radius, top + radius],
            [right - radius, bottom - radius],
            [left + radius, bottom - radius],
            [left + radius, top + radius],
        ]
        .into_iter()
        .enumerate()
        {
            for sample in 0..=8 {
                let angle = (index as f32 - 1.0 + sample as f32 / 8.0) * PI * 0.5;
                points.push([x + radius * angle.cos(), y + radius * angle.sin()]);
            }
        }
    }
    points.push(points[0]);
    let point = |path: &mut String, command: char, [x, y]: [f32; 2]| {
        let _ = write!(path, "{command} {x:.2} {y:.2} ");
    };
    let mut side = wet(points[0]);
    point(&mut paths[side as usize], 'M', points[0]);
    for pair in points.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        let position = |u: f32| [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u];
        let samples = (((b[0] - a[0]).abs().max((b[1] - a[1]).abs()) / 4.0).ceil() as usize).max(1);
        for i in 1..=samples {
            let u = i as f32 / samples as f32;
            let next = wet(position(u));
            if next != side {
                let (mut lo, mut hi) = ((i - 1) as f32 / samples as f32, u);
                for _ in 0..6 {
                    let mid = (lo + hi) * 0.5;
                    if wet(position(mid)) == side {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                let split = position((lo + hi) * 0.5);
                point(&mut paths[side as usize], 'L', split);
                side = next;
                point(&mut paths[side as usize], 'M', split);
            }
        }
        point(&mut paths[side as usize], 'L', b);
    }
    paths
}

fn add_circle(path: &mut String, x: f32, y: f32, r: f32) {
    if r > 0.0 {
        let (left, right) = (x - r, x + r);
        let _ = write!(path, "M {left} {y} A {r} {r} 0 1 1 {right} {y} A {r} {r} 0 1 1 {left} {y} Z");
    }
}
