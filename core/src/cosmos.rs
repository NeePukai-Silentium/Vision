//! Procedural space for filler tiles: one continuous space that scrolls with the feed, so every filler is a window
//! onto the same space. The software renderer has no shaders, so the picture is computed here at a reduced
//! resolution (Slint scales it up smoothly) a few times a second, and only while fillers are on screen.
//!
//! - Background: the deep color.
//! - Nebulae: fractal value noise (fBm) in the nebula color (a little lighter and darker in places), drifting
//!   slowly — no jumps.
//! - Stars: scattered by a hash (no grid pattern visible), in two layers that drift at different speeds;
//!   each star wanders a little and twinkles.
//!
//! Every layer is blended over the one below it (not added), so any color works, black included.

use slint::{Color, Rgba8Pixel, SharedPixelBuffer};

/// One color scheme of the space (`cosmos_dark.*` / `cosmos_light.*` in Collecta's theme.ini).
#[derive(Clone, Copy, PartialEq)]
pub struct CosmosPalette {
    pub deep: Color,
    pub nebula: Color,
    pub star: Color,
    pub glow: [Color; 3],
}

/// The space of the dark theme and of the light one (the values of Collecta's theme.ini, which can change them).
#[derive(Clone, Copy, PartialEq)]
pub struct CosmosSchemes {
    pub dark: CosmosPalette,
    pub light: CosmosPalette,
}

pub fn defaults() -> CosmosSchemes {
    let c = |hex: u32| Color::from_rgb_u8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
    CosmosSchemes {
        dark: CosmosPalette { deep: c(0x120f26), nebula: c(0x7b5cff), star: c(0xf4efff), glow: [c(0x35c8b8), c(0x568bff), c(0xa071ff)] },
        light: CosmosPalette { deep: c(0xdad0c4), nebula: c(0xd7c39c), star: c(0x201600), glow: [c(0x9ac9ae), c(0xd8a5bd), c(0x9bbce4)] },
    }
}

/// Sets one color of a scheme from a `cosmos_dark.<field>` / `cosmos_light.<field>` key.
pub fn set_color(palette: &mut CosmosPalette, field: &str, color: Color) {
    match field {
        "deep" => palette.deep = color,
        "nebula" => palette.nebula = color,
        "star" => palette.star = color,
        "glow1" => palette.glow[0] = color,
        "glow2" => palette.glow[1] = color,
        "glow3" => palette.glow[2] = color,
        _ => {}
    }
}

fn rgb(color: Color) -> [f32; 3] {
    [color.red() as f32 / 255.0, color.green() as f32 / 255.0, color.blue() as f32 / 255.0]
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn lerp4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
}

/// 0 … 1 from two whole numbers and a seed.
fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0x00ff_ffff) as f32 / 16_777_216.0
}

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (smooth(x - ix as f32), smooth(y - iy as f32));
    let a = hash(ix, iy, seed);
    let b = hash(ix + 1, iy, seed);
    let c = hash(ix, iy + 1, seed);
    let d = hash(ix + 1, iy + 1, seed);
    let top = a + (b - a) * fx;
    let bottom = c + (d - c) * fx;
    top + (bottom - top) * fy
}

/// Fractal noise: four octaves, 0 … 1.
fn fbm(x: f32, y: f32, seed: u32) -> f32 {
    let (mut sum, mut amplitude, mut frequency, mut total) = (0.0, 0.5, 1.0, 0.0);
    for octave in 0..4 {
        sum += value_noise(x * frequency, y * frequency, seed + octave) * amplitude;
        total += amplitude;
        amplitude *= 0.5;
        frequency *= 2.03;
    }
    sum / total
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    smooth(((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0))
}

/// The curve field of "Сияние": its curves are the levels of `sin(y * 2.35)`.
fn veil_field(qx: f32, qy: f32, t: f32) -> f32 {
    qy + qx * 0.38 + (qx * 1.5 - t * 0.18).sin() * 0.48 + (qx * 3.7 + t * 0.3).sin() * 0.12
}

/// How much the field `field` at (`x`, `y`) of the space changes so the curves near the mouse part around it: the ones
/// on each side move away from it, none moves towards it. The change grows smoothly with the distance in the field
/// and never folds a curve (it stays monotonic), so no line jumps from one side to the other. The stars and the
/// background stay where they are. The same as `cloud_at` of cosmos.wgsl.
fn veil_bend(x: f32, y: f32, field: f32, t: f32, pointer: StarPointer) -> f32 {
    let [px, py] = pointer.position;
    let falloff = smoothstep(0.0, 1.0, 1.0 - (x - px).hypot(y - py) / pointer.radius.max(1.0));
    if falloff <= 0.0 {
        return 0.0;
    }
    let at_pointer = veil_field(px / 340.0 + t * 0.011, py / 340.0 - t * 0.008, t);
    let push = pointer.strength / 340.0 * falloff;
    -push * ((field - at_pointer) / (push * 1.5 + 0.05)).tanh()
}

/// Star layers: cell size and drift speed in logical pixels (per second), star size.
const LAYERS: [(f32, [f32; 2], f32); 2] = [(30.0, [4.0, -1.2], 1.1), (56.0, [1.8, -0.5], 1.7)];

/// The part of the space whose top left corner is at (`left`, `top`) of the space and which is `width` ×
/// `height` logical pixels big, at time `t` (seconds); one picture pixel per `step` logical pixels.
#[derive(Clone, Copy)]
pub struct StarPointer {
    pub position: [f32; 2],
    pub radius: f32,
    pub strength: f32,
}

/// `veil_pointer`: the curves of "Сияние" bend away from it (`strength` logical pixels at the mouse).
#[allow(clippy::too_many_arguments)]
pub fn render(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    step: f32,
    t: f32,
    palette: &CosmosPalette,
    veil: bool,
    pointer: Option<StarPointer>,
    veil_pointer: Option<StarPointer>,
    softness: f32,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let w = ((width / step).ceil() as usize).max(1);
    let h = ((height / step).ceil() as usize).max(1);
    let (deep, nebula, star) = (rgb(palette.deep), rgb(palette.nebula), rgb(palette.star));

    let glow_colors = palette.glow.map(rgb);

    // Nebulae change slowly across the picture: computed on a grid of every other pixel and interpolated.
    // Each grid point holds the nebula's color there and how dense it is.
    let (gw, gh) = (w / 2 + 2, h / 2 + 2);
    let mut grid = vec![[0.0f32; 4]; gw * gh];
    for gy in 0..gh {
        for gx in 0..gw {
            let (lx, ly) = (left + gx as f32 * 2.0 * step, top + gy as f32 * 2.0 * step);
            let (qx, qy) = (lx / 340.0 + t * 0.011, ly / 340.0 - t * 0.008);
            let tone = smoothstep(0.3, 0.7, fbm(qx * 1.6 + 5.2 - t * 0.004, qy * 1.6 + 1.3, 37));
            let (color, density) = if veil {
                // A broad, curved light band with a narrower, moving crest.
                let field = veil_field(qx, qy, t);
                let y = field + veil_pointer.map_or(0.0, |pointer| veil_bend(lx, ly, field, t, pointer));
                let wave = (y * 2.35).sin().abs();
                let body = 1.0 - smoothstep(0.04, 0.85, wave);
                let crest = 1.0 - smoothstep(0.01, 0.24, ((y + 0.09) * 2.35).sin().abs());
                let phase = (t / 42.0 + qx * 0.11 - qy * 0.06).rem_euclid(1.0) * 3.0;
                let band = phase.floor() as usize % 3;
                let glow = lerp3(glow_colors[band], glow_colors[(band + 1) % 3], smoothstep(0.0, 1.0, phase.fract()));
                let base = lerp3(deep, nebula, 0.23 + tone * 0.46);
                (lerp3(base, glow, body * (0.12 + tone * 0.29) + crest * 0.28), 1.0)
            } else {
                let shape = fbm(qx, qy, 11);
                (lerp3(deep, nebula, 0.55 + tone * 0.45), smoothstep(0.40, 0.82, shape) * 0.75 + smoothstep(0.25, 0.9, shape) * 0.18)
            };
            grid[gy * gw + gx] = [color[0], color[1], color[2], density];
        }
    }

    let mut pixels = vec![[0.0f32; 3]; w * h];
    let mut row_blend = vec![[0.0f32; 4]; gw];
    for (y, output) in pixels.chunks_exact_mut(w).enumerate() {
        let start = (y / 2) * gw;
        let top = &grid[start..start + gw];
        let row = if y % 2 == 0 {
            top
        } else {
            let bottom = &grid[start + gw..start + 2 * gw];
            for ((target, &a), &b) in row_blend.iter_mut().zip(top).zip(bottom) {
                *target = lerp4(a, b, 0.5);
            }
            &row_blend
        };
        for (x, pixel) in output.iter_mut().enumerate() {
            let left = row[x / 2];
            let cloud = if x % 2 == 0 { left } else { lerp4(left, row[x / 2 + 1], 0.5) };
            *pixel = lerp3(deep, [cloud[0], cloud[1], cloud[2]], cloud[3]);
        }
    }

    let mut horizontal = Vec::new();
    for_each_star([left, top, width, height], t, pointer, |sx, sy, size, brightness| {
        let sigma = (size * softness / step).max((0.5 * softness).max(0.3));
        let (px, py) = (sx / step, sy / step);
        let reach = (sigma * 2.5).ceil() as i32;
        let left = (px as i32 - reach).max(0);
        let right = (px as i32 + reach).min(w as i32 - 1);
        let inv_sigma = -0.5 / (sigma * sigma);
        let gaussian = |d: f32| (d * d * inv_sigma).exp();
        // The Gaussian is separable. Reuse the horizontal weights on every row.
        horizontal.clear();
        horizontal.extend((left..=right).map(|x| gaussian(x as f32 + 0.5 - px)));
        for yy in (py as i32 - reach).max(0)..=(py as i32 + reach).min(h as i32 - 1) {
            let strength = brightness * gaussian(yy as f32 + 0.5 - py);
            let start = yy as usize * w + left as usize;
            for (index, &weight) in horizontal.iter().enumerate() {
                let pixel = &mut pixels[start + index];
                *pixel = lerp3(*pixel, star, strength * weight);
            }
        }
    });

    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
    for (out, pixel) in buffer.make_mut_slice().iter_mut().zip(&pixels) {
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        *out = Rgba8Pixel { r: byte(pixel[0]), g: byte(pixel[1]), b: byte(pixel[2]), a: 255 };
    }
    buffer
}

/// Emit logical star coordinates in the view, for raster and vector renderers.
pub fn for_each_star([left, top, width, height]: [f32; 4], t: f32, pointer: Option<StarPointer>, mut emit: impl FnMut(f32, f32, f32, f32)) {
    for (layer, (cell, speed, size)) in LAYERS.iter().enumerate() {
        // A star at `s` of the space (drift included) is at `s + shift` of the picture.
        let (shift_x, shift_y) = (speed[0] * t - left, speed[1] * t - top);
        let first_x = ((-shift_x - cell) / cell).floor() as i32;
        let last_x = ((width - shift_x + cell) / cell).ceil() as i32;
        let first_y = ((-shift_y - cell) / cell).floor() as i32;
        let last_y = ((height - shift_y + cell) / cell).ceil() as i32;
        let seed = 101 + layer as u32 * 17;
        for cy in first_y..=last_y {
            for cx in first_x..=last_x {
                if hash(cx, cy, seed) > 0.55 {
                    continue;
                }
                let r = |n: u32| hash(cx, cy, seed + n);
                let wander = |n: u32| (t * (0.15 + 0.35 * r(n)) + r(n + 1) * std::f32::consts::TAU).sin() * cell * 0.12;
                let sx = (cx as f32 + 0.15 + 0.7 * r(2)) * cell + wander(3) + shift_x;
                let sy = (cy as f32 + 0.15 + 0.7 * r(5)) * cell + wander(6) + shift_y;
                let twinkle = 0.55 + 0.45 * (t * (0.8 + 2.2 * r(8)) + r(9) * std::f32::consts::TAU).sin();
                let brightness = (0.35 + 0.65 * r(10)) * twinkle;
                let (mut x, mut y) = (sx, sy);
                if let Some(pointer) = pointer {
                    let [px, py] = pointer.position;
                    let (dx, dy) = (sx + left - px, sy + top - py);
                    let distance = dx.hypot(dy);
                    if distance < pointer.radius {
                        let falloff = smoothstep(0.0, 1.0, 1.0 - distance / pointer.radius);
                        let push = 8.0 * pointer.strength * falloff / distance.max(2.0);
                        x += dx * push;
                        y += dy * push;
                    }
                }
                emit(x, y, size * (0.6 + 0.8 * r(11)), brightness);
            }
        }
    }
}
