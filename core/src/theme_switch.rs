//! A new theme (dark ↔ light, another theme set) spreads like a liquid from the button pressed (Theme.switching … in core/ui/theme.slint).
//! Every element mixes the old and the new colors by where it is relative to a wavy front; this module moves the
//! front (`Theme.wave` 0 → 1) every frame and draws the window background with the same front at a low
//! resolution. Nothing is frozen: the app keeps working during the switch. A press during a switch is ignored.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{Color, ComponentHandle, Global, Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};

use crate::{Accent, Palette, Theme};
#[path = "theme_pour.rs"]
mod theme_pour;

const FRAME: Duration = Duration::from_millis(16);
/// The window background during the switch: one picture pixel per this many logical pixels.
const BACKDROP_STEP: f32 = 8.0;

/// Where the wave is; the same numbers as Theme's `wave-*` properties.
#[derive(Clone, Copy)]
struct Wave {
    kind: i32,
    x: f32,
    y: f32,
    reach: f32,
    dir: (f32, f32),
}

/// 0 … 1: how far the new theme has reached (x, y). Keep in step with `wave-mix` in core/ui/theme.slint.
fn wave_mix(wave: &Wave, progress: f32, x: f32, y: f32) -> f32 {
    let (px, py) = (x - wave.x, y - wave.y);
    let reach = wave.reach.max(1.0);
    let (along, across) = if wave.kind == 1 {
        (px * wave.dir.0 + py * wave.dir.1, py * wave.dir.0 - px * wave.dir.1)
    } else {
        ((px * px + py * py).sqrt(), py.atan2(px).to_degrees() * reach / 180.0)
    };
    let amp = reach * if wave.kind == 2 { 0.12 } else { 0.07 };
    let soft = reach
        * match wave.kind {
            2 => 0.22,
            1 => 0.05,
            _ => 0.06,
        };
    let (k1, k2, k3) = if wave.kind == 2 { (2.0, 3.0, 5.0) } else { (3.0, 7.0, 13.0) };
    let sin = |degrees: f32| degrees.to_radians().sin();
    let ripple = 0.55 * sin(across / reach * k1 * 180.0 + progress * 260.0)
        + 0.30 * sin(across / reach * k2 * 180.0 - progress * 420.0 + 75.0)
        + 0.15 * sin(across / reach * k3 * 180.0 + progress * 610.0 + 120.0);
    let front = progress * (reach + amp * 2.0 + soft) - amp;
    ((front + amp * ripple - along) / soft).clamp(0.0, 1.0)
}

/// The front of a running switch, for what an app draws itself: a text drawn with the old colors and with the new ones is
/// put together from both pictures.
#[allow(dead_code)]
pub struct Front {
    progress: f32,
    kind: FrontKind,
}

#[allow(dead_code)]
enum FrontKind {
    Wave(Wave),
    Pour(theme_pour::Front),
}

#[allow(dead_code)]
impl Front {
    /// `None` while no switch is running.
    pub fn of(theme: &Theme) -> Option<Self> {
        if !theme.get_switching() {
            return None;
        }
        let kind = if theme.get_pour_mode() > 0 {
            FrontKind::Pour(theme_pour::Front::of(theme))
        } else {
            FrontKind::Wave(Wave {
                kind: theme.get_wave_kind(),
                x: theme.get_wave_x(),
                y: theme.get_wave_y(),
                reach: theme.get_wave_reach(),
                dir: (theme.get_wave_dir_x(), theme.get_wave_dir_y()),
            })
        };
        Some(Self { progress: theme.get_wave(), kind })
    }

    /// One row of a picture: `old` where the front hasn't come yet, `new` behind it, both mixed at its edge.
    /// `left`, `y`: where the row starts in the window, logical pixels; `step`: the size of one picture pixel in them.
    pub fn blend_row(&self, old: &[Rgba8Pixel], new: &[Rgba8Pixel], out: &mut [Rgba8Pixel], left: f32, y: f32, step: f32) {
        /// How many pixels share one mix of the soft wave.
        const RUN: usize = 4;
        let mut from = 0;
        while from < out.len() {
            let to = match &self.kind {
                FrontKind::Wave(_) => (from + RUN).min(out.len()),
                FrontKind::Pour(_) => from + 1,
            };
            // Empty places are the same in both.
            if old[from..to] == new[from..to] {
                out[from..to].copy_from_slice(&new[from..to]);
                from = to;
                continue;
            }
            let x = left + (from + to) as f32 * 0.5 * step;
            let part = match &self.kind {
                FrontKind::Wave(wave) => wave_mix(wave, self.progress, x, y),
                FrontKind::Pour(front) => front.mix(x, y),
            };
            match (part * 256.0) as u32 {
                0 => out[from..to].copy_from_slice(&old[from..to]),
                256 => out[from..to].copy_from_slice(&new[from..to]),
                part => {
                    let channel = |a: u8, b: u8| ((u32::from(a) * (256 - part) + u32::from(b) * part) >> 8) as u8;
                    for index in from..to {
                        let (a, b) = (old[index], new[index]);
                        out[index] = Rgba8Pixel { r: channel(a.r, b.r), g: channel(a.g, b.g), b: channel(a.b, b.b), a: channel(a.a, b.a) };
                    }
                }
            }
            from = to;
        }
    }
}

/// The easing of a theme switch by its name (`switch_easing` in styles.ini); formulas of easings.net.
/// An unknown name is ease-in-out-cubic.
pub fn ease(name: &str, t: f32) -> f32 {
    use std::f32::consts::PI;
    let t = t.clamp(0.0, 1.0);
    let back = 1.70158;
    match name {
        "linear" => t,
        "ease-in-sine" => 1.0 - (t * PI / 2.0).cos(),
        "ease-out-sine" => (t * PI / 2.0).sin(),
        "ease-in-out-sine" => -((PI * t).cos() - 1.0) / 2.0,
        "ease-in-quad" => t * t,
        "ease-out-quad" => 1.0 - (1.0 - t).powi(2),
        "ease-in-out-quad" => {
            if t < 0.5 {
                2.0 * t * t
            } else {
                1.0 - (-2.0 * t + 2.0).powi(2) / 2.0
            }
        }
        "ease-in" | "ease-in-cubic" => t * t * t,
        "ease-out" | "ease-out-cubic" => 1.0 - (1.0 - t).powi(3),
        "ease-in-quart" => t.powi(4),
        "ease-out-quart" => 1.0 - (1.0 - t).powi(4),
        "ease-in-out-quart" => {
            if t < 0.5 {
                8.0 * t.powi(4)
            } else {
                1.0 - (-2.0 * t + 2.0).powi(4) / 2.0
            }
        }
        "ease-in-expo" => {
            if t <= 0.0 {
                0.0
            } else {
                2f32.powf(10.0 * t - 10.0)
            }
        }
        "ease-out-expo" => {
            if t >= 1.0 {
                1.0
            } else {
                1.0 - 2f32.powf(-10.0 * t)
            }
        }
        "ease-in-out-expo" => {
            if t <= 0.0 {
                0.0
            } else if t >= 1.0 {
                1.0
            } else if t < 0.5 {
                2f32.powf(20.0 * t - 10.0) / 2.0
            } else {
                (2.0 - 2f32.powf(-20.0 * t + 10.0)) / 2.0
            }
        }
        "ease-in-circ" => 1.0 - (1.0 - t * t).sqrt(),
        "ease-out-circ" => (1.0 - (t - 1.0).powi(2)).sqrt(),
        "ease-in-out-circ" => {
            if t < 0.5 {
                (1.0 - (1.0 - (2.0 * t).powi(2)).sqrt()) / 2.0
            } else {
                ((1.0 - (-2.0 * t + 2.0).powi(2)).sqrt() + 1.0) / 2.0
            }
        }
        "ease-out-back" => 1.0 + (back + 1.0) * (t - 1.0).powi(3) + back * (t - 1.0).powi(2),
        "ease-in-out-back" => {
            let c = back * 1.525;
            if t < 0.5 {
                (2.0 * t).powi(2) * ((c + 1.0) * 2.0 * t - c) / 2.0
            } else {
                ((2.0 * t - 2.0).powi(2) * ((c + 1.0) * (t * 2.0 - 2.0) + c) + 2.0) / 2.0
            }
        }
        _ => {
            if t < 0.5 {
                4.0 * t * t * t
            } else {
                1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
            }
        }
    }
}

fn mix(a: Color, b: Color, t: f32) -> [f32; 3] {
    let channel = |x: u8, y: u8| x as f32 + (y as f32 - x as f32) * t;
    [channel(a.red(), b.red()), channel(a.green(), b.green()), channel(a.blue(), b.blue())]
}

/// The window background (the light gradient of both themes) with the front drawn in.
/// `area` — where the background is in the window: x, y, width, height, logical pixels.
fn backdrop(wave: &Wave, progress: f32, area: [f32; 4], old: &Palette, new: &Palette) -> Image {
    let [left, top, width, height] = area;
    let w = ((width / BACKDROP_STEP).ceil() as u32).max(1);
    let h = ((height / BACKDROP_STEP).ceil() as u32).max(1);
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    let pixels = buffer.make_mut_slice();
    for y in 0..h {
        for x in 0..w {
            let (lx, ly) = ((x as f32 + 0.5) * width / w as f32, (y as f32 + 0.5) * height / h as f32);
            // Slint's 135° gradient: from the top left corner to the bottom right one.
            let along = (lx + ly) / (width + height);
            let was = mix(old.bg, old.bg2, along);
            let will = mix(new.bg, new.bg2, along);
            let m = wave_mix(wave, progress, left + lx, top + ly);
            let byte = |c: usize| (was[c] + (will[c] - was[c]) * m).round().clamp(0.0, 255.0) as u8;
            pixels[(y * w + x) as usize] = Rgba8Pixel { r: byte(0), g: byte(1), b: byte(2), a: 255 };
        }
    }
    Image::from_rgba8(buffer)
}

struct Running {
    wave: Wave,
    started: Instant,
    duration: Duration,
    easing: slint::SharedString,
    old: Palette,
}

/// Runs the wave. Made by `connect`; an app that changes the theme in other ways (another theme set, the mode
/// chosen in its settings) calls `start` itself.
pub struct Switcher<C: ComponentHandle> {
    weak: slint::Weak<C>,
    area: Rc<dyn Fn(&C) -> [f32; 4]>,
    running: Rc<RefCell<Option<Running>>>,
    timer: Rc<Timer>,
}

/// `area` gives where the window background is (it changes with the Windows 10 shadow margin).
/// `Theme.toggle-requested` flips dark ↔ light with the wave.
pub fn connect<C>(component: &C, area: impl Fn(&C) -> [f32; 4] + 'static) -> Rc<Switcher<C>>
where
    C: ComponentHandle + 'static,
    for<'a> Theme<'a>: Global<'a, C>,
{
    let switcher = Rc::new(Switcher {
        weak: component.as_weak(),
        area: Rc::new(area),
        running: Rc::default(),
        timer: Rc::new(Timer::default()),
    });
    let toggler = switcher.clone();
    component.global::<Theme>().on_toggle_requested(move |x, y| {
        toggler.start(x, y, |theme| theme.set_dark(!theme.get_dark()));
    });
    switcher
}

impl<C> Switcher<C>
where
    C: ComponentHandle + 'static,
    for<'a> Theme<'a>: Global<'a, C>,
{
    /// A switch is running; a new one would be ignored.
    pub fn busy(&self) -> bool {
        self.running.borrow().is_some()
    }

    /// Spreads the theme that `change` sets (palettes, accents, `dark`) from (x, y), window coordinates.
    /// `false`, and nothing changed, while another switch is running.
    pub fn start(&self, x: f32, y: f32, change: impl FnOnce(&Theme)) -> bool {
        let Some(component) = self.weak.upgrade() else {
            return false;
        };
        if self.busy() {
            return false;
        }
        let area = &self.area;
        let running = &self.running;
        let timer = &self.timer;
        let theme = component.global::<Theme>();
        let rect = area(&component);
        let mode = theme.get_transition_version();
        theme.set_pour_mode(mode);
        let kind = theme.get_wave_kind();
        let corners =
            [(rect[0], rect[1]), (rect[0] + rect[2], rect[1]), (rect[0], rect[1] + rect[3]), (rect[0] + rect[2], rect[1] + rect[3])];
        let wave = if kind == 1 && mode == 0 {
            // A front rolling from the button towards the middle of the window and on across it.
            let (cx, cy) = (rect[0] + rect[2] / 2.0 - x, rect[1] + rect[3] / 2.0 - y);
            let length = (cx * cx + cy * cy).sqrt().max(1.0);
            let dir = (cx / length, cy / length);
            let along = |(px, py): (f32, f32)| (px - x) * dir.0 + (py - y) * dir.1;
            let behind = corners.iter().map(|c| along(*c)).fold(0.0f32, f32::min);
            let ahead = corners.iter().map(|c| along(*c)).fold(0.0f32, f32::max);
            Wave { kind, x: x + dir.0 * behind, y: y + dir.1 * behind, reach: ahead - behind, dir }
        } else {
            let reach = corners.iter().map(|(px, py)| ((px - x).powi(2) + (py - y).powi(2)).sqrt()).fold(0.0, f32::max);
            Wave { kind, x, y, reach, dir: (1.0, 0.0) }
        };
        let old = theme.get_color();
        theme.set_from_palette(old.clone());
        theme.set_from_accent(Accent { color: theme.get_accent(), text: theme.get_accent_text() });
        theme.set_wave_kind(wave.kind);
        theme.set_wave_x(wave.x);
        theme.set_wave_y(wave.y);
        theme.set_wave_reach(wave.reach);
        theme.set_wave_dir_x(wave.dir.0);
        theme.set_wave_dir_y(wave.dir.1);
        theme.set_wave(0.0);
        change(&theme);
        if mode == 0 {
            theme.set_wave_backdrop(backdrop(&wave, 0.0, rect, &old, &theme.get_color()));
        } else {
            theme_pour::draw(&theme, rect, 0.0);
        }
        theme.set_switches(theme.get_switches().wrapping_add(1));
        theme.set_switching(true);

        let duration = Duration::from_millis(theme.get_switch_ms().max(0) as u64);
        let easing = theme.get_switch_easing();
        *running.borrow_mut() = Some(Running { wave, started: Instant::now(), duration, easing, old });
        let weak = self.weak.clone();
        let state = running.clone();
        let area = area.clone();
        let stopper = timer.clone();
        let tick = move || {
            let Some(component) = weak.upgrade() else {
                return;
            };
            let theme = component.global::<Theme>();
            let mut slot = state.borrow_mut();
            let Some(run) = slot.as_ref() else {
                return;
            };
            let t = run.started.elapsed().as_secs_f32() / run.duration.as_secs_f32().max(0.001);
            if t >= 1.0 {
                theme.set_switching(false);
                theme.set_wave(1.0);
                theme.set_wave_backdrop(Image::default());
                slot.take();
                stopper.stop();
                return;
            }
            let progress = if mode == 2 { theme_pour::sine_ease(t) } else { ease(&run.easing, t) };
            theme.set_wave(progress);
            let rect = area(&component);
            if mode == 0 {
                theme.set_wave_backdrop(backdrop(&run.wave, progress, rect, &run.old, &theme.get_color()));
            } else {
                theme_pour::draw(&theme, rect, progress);
            }
        };
        timer.start(TimerMode::Repeated, FRAME, tick);
        true
    }
}
