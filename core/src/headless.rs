//! Drawing a window into a picture without showing it on screen: for development builds, so a window's look can
//! be checked as a PNG.
//! Install before the first window is created; then `pump` lets background work and timers run, `capture` saves.

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::PhysicalSize;
use slint::Rgb8Pixel;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{EventLoopProxy, Key, Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent};

type Job = Box<dyn FnOnce() + Send>;

struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    queue: Arc<Mutex<Vec<Job>>>,
    start: Instant,
}

struct Proxy {
    queue: Arc<Mutex<Vec<Job>>>,
}

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), slint::EventLoopError> {
        self.queue.lock().map_err(|_| slint::EventLoopError::EventLoopTerminated)?.push(event);
        Ok(())
    }
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy { queue: self.queue.clone() }))
    }
}

/// `SILENTIUM_SNAPSHOT=<out.png>` (and `SILENTIUM_SNAPSHOT_SIZE=1000x640`): the app draws its first window into the file
/// instead of showing it. For checks in development builds.
pub fn from_env() -> Option<(Handle, std::path::PathBuf)> {
    let out = std::env::var_os("SILENTIUM_SNAPSHOT")?;
    let (width, height) = std::env::var("SILENTIUM_SNAPSHOT_SIZE")
        .ok()
        .and_then(|size| {
            let (w, h) = size.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1000, 640));
    Some((install(width, height).ok()?, out.into()))
}

pub struct Handle {
    window: Rc<MinimalSoftwareWindow>,
    queue: Arc<Mutex<Vec<Job>>>,
    size: (u32, u32),
    on_move: Option<Box<dyn Fn(slint::LogicalPosition)>>,
}

/// Makes every window of this process draw off screen, `width × height` physical pixels.
pub fn install(width: u32, height: u32) -> Result<Handle, String> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(width, height));
    let queue: Arc<Mutex<Vec<Job>>> = Arc::default();
    slint::platform::set_platform(Box::new(Headless { window: window.clone(), queue: queue.clone(), start: Instant::now() }))
        .map_err(|error| format!("{error:?}"))?;
    Ok(Handle { window, queue, size: (width, height), on_move: None })
}

impl Handle {
    /// What an app learns about the mouse from winit, for a window that has none.
    #[allow(dead_code)]
    pub fn on_move(&mut self, observer: impl Fn(slint::LogicalPosition) + 'static) {
        self.on_move = Some(Box::new(observer));
    }

    /// The checks of a development build: `SILENTIUM_SCRIPT` acts on the window like a user and saves pictures on
    /// the way; without it the window is drawn once into `out`. Commands go through `;`:
    /// `wait 500`, `move 10 20`, `click 10 20`, `double 10 20`, `right 10 20`, `down 10 20`, `up 10 20`,
    /// `drag 10 20 300 20`, `scroll 10 20 -120`, `key ctrl+z`, `hold shift`, `free shift`, `type текст`, `size 800 600`, `snap name.png`
    /// (next to `out`).
    pub fn play(&mut self, out: &std::path::Path) -> Result<(), String> {
        let Ok(script) = std::env::var("SILENTIUM_SCRIPT") else {
            self.pump(Duration::from_millis(2500));
            return self.capture(out);
        };
        for line in script.split(';').map(str::trim).filter(|line| !line.is_empty()) {
            let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
            let numbers: Vec<f32> = rest.split_whitespace().filter_map(|part| part.parse().ok()).collect();
            let at = |index: usize| {
                slint::LogicalPosition::new(numbers.get(index).copied().unwrap_or(0.0), numbers.get(index + 1).copied().unwrap_or(0.0))
            };
            match command {
                "wait" => self.pump(Duration::from_millis(numbers.first().copied().unwrap_or(100.0) as u64)),
                "move" => self.moved(at(0)),
                "click" => self.press(at(0), PointerEventButton::Left, 1),
                "double" => self.press(at(0), PointerEventButton::Left, 2),
                "right" => self.press(at(0), PointerEventButton::Right, 1),
                "down" => {
                    self.moved(at(0));
                    self.send(WindowEvent::PointerPressed { position: at(0), button: PointerEventButton::Left });
                }
                "up" => {
                    self.moved(at(0));
                    self.send(WindowEvent::PointerReleased { position: at(0), button: PointerEventButton::Left });
                }
                "drag" => {
                    let (from, to) = (at(0), at(2));
                    self.moved(from);
                    self.send(WindowEvent::PointerPressed { position: from, button: PointerEventButton::Left });
                    for step in 1..=12 {
                        let part = step as f32 / 12.0;
                        self.moved(slint::LogicalPosition::new(from.x + (to.x - from.x) * part, from.y + (to.y - from.y) * part));
                    }
                    self.send(WindowEvent::PointerReleased { position: to, button: PointerEventButton::Left });
                }
                "scroll" => {
                    self.moved(at(0));
                    let delta_y = numbers.get(2).copied().unwrap_or(-60.0);
                    self.send(WindowEvent::PointerScrolled { position: at(0), delta_x: 0.0, delta_y });
                }
                "key" => {
                    self.hold(rest);
                    self.free(rest);
                }
                "hold" => self.hold(rest),
                "free" => self.free(rest),
                "type" => {
                    for letter in rest.chars() {
                        self.send(WindowEvent::KeyPressed { text: letter.into() });
                        self.send(WindowEvent::KeyReleased { text: letter.into() });
                    }
                }
                "size" => {
                    self.size = (at(0).x as u32, at(0).y as u32);
                    self.window.set_size(PhysicalSize::new(self.size.0, self.size.1));
                    self.send(WindowEvent::Resized { size: slint::LogicalSize::new(self.size.0 as f32, self.size.1 as f32) });
                    self.pump(Duration::from_millis(50));
                }
                "snap" => self.capture(&out.with_file_name(rest))?,
                _ => return Err(format!("Нет команды «{command}»")),
            }
        }
        Ok(())
    }

    fn send(&self, event: WindowEvent) {
        let _ = self.window.window().dispatch_event_with_result(event);
        self.pump(Duration::from_millis(20));
    }

    fn moved(&self, position: slint::LogicalPosition) {
        if let Some(observer) = &self.on_move {
            observer(position);
        }
        self.send(WindowEvent::PointerMoved { position });
    }

    fn press(&self, position: slint::LogicalPosition, button: PointerEventButton, times: usize) {
        self.moved(position);
        for _ in 0..times {
            self.send(WindowEvent::PointerPressed { position, button });
            self.send(WindowEvent::PointerReleased { position, button });
        }
    }

    fn hold(&self, chord: &str) {
        for text in Self::keys(chord) {
            self.send(WindowEvent::KeyPressed { text });
        }
    }

    fn free(&self, chord: &str) {
        for text in Self::keys(chord).into_iter().rev() {
            self.send(WindowEvent::KeyReleased { text });
        }
    }

    /// `ctrl+shift+z`, `esc`, `space`, `del`, `left`.
    fn keys(chord: &str) -> Vec<slint::SharedString> {
        chord
            .split('+')
            .map(|name| match name.trim().to_ascii_lowercase().as_str() {
                "ctrl" => Key::Control.into(),
                "shift" => Key::Shift.into(),
                "alt" => Key::Alt.into(),
                "esc" => Key::Escape.into(),
                "enter" => Key::Return.into(),
                "tab" => Key::Tab.into(),
                "del" => Key::Delete.into(),
                "back" => Key::Backspace.into(),
                "left" => Key::LeftArrow.into(),
                "right" => Key::RightArrow.into(),
                "up" => Key::UpArrow.into(),
                "down" => Key::DownArrow.into(),
                "pgup" => Key::PageUp.into(),
                "pgdn" => Key::PageDown.into(),
                "home" => Key::Home.into(),
                "end" => Key::End.into(),
                "f2" => Key::F2.into(),
                "space" => " ".into(),
                other => other.into(),
            })
            .collect()
    }

    /// Runs what background threads sent to the window and the timers, for `time`.
    pub fn pump(&self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            let jobs: Vec<Job> = self.queue.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
            for job in jobs {
                job();
            }
            slint::platform::update_timers_and_animations();
            // Animations run only in a window that is drawn.
            self.window.request_redraw();
            self.draw();
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn draw(&self) -> Vec<Rgb8Pixel> {
        let (width, height) = self.size;
        // The app may have asked for the size it was closed with.
        if self.window.window().size() != PhysicalSize::new(width, height) {
            self.window.set_size(PhysicalSize::new(width, height));
        }
        let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, width as usize);
        });
        pixels
    }

    /// Draws the window and saves it as PNG.
    pub fn capture(&self, path: &std::path::Path) -> Result<(), String> {
        let (width, height) = self.size;
        self.window.set_size(PhysicalSize::new(width, height));
        self.window.request_redraw();
        let rgb: Vec<u8> = self
            .draw().iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        std::fs::write(path, png(width, height, &rgb)).map_err(|error| error.to_string())
    }
}

/// An uncompressed PNG (stored deflate blocks): no image library needed for a development snapshot.
fn png(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { 0xEDB8_8320 ^ (crc >> 1) } else { crc >> 1 };
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let sum = crc(&out[start..]);
        out.extend(sum.to_be_bytes());
    }
    let mut raw = Vec::with_capacity(rgb.len() + height as usize);
    for row in rgb.chunks(width as usize * 3) {
        raw.push(0);
        raw.extend(row);
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (index, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(index + 1 == blocks.len()));
        let len = block.len() as u16;
        zlib.extend(len.to_le_bytes());
        zlib.extend((!len).to_le_bytes());
        zlib.extend(*block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend(((b << 16) | a).to_be_bytes());
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}
