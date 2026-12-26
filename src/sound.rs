//! The sound of the video. FFmpeg only decodes it: it is Vision that plays, so Windows shows Vision in the volume mixer,
//! with its own name and icon, for as long as its window is open. The picture sets the time: the sound begins with the
//! first frame on screen and catches up when it falls behind.

use std::io::Read;
use std::path::Path;
use std::process::ChildStdout;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE, EDataFlow, ERole, IAudioClient,
    IAudioRenderClient, IAudioSessionControl, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, WAVEFORMATEX,
    eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::core::{HSTRING, PCWSTR, implement, w};

use crate::video::{Running, SOUND_CHANNELS, SOUND_RATE, Tools};

const CHANNELS: usize = SOUND_CHANNELS as usize;
/// Frames of sound in one block, and how many blocks are decoded ahead (about two seconds).
const BLOCK: usize = 1024;
const AHEAD: usize = 96;
/// How much is handed to Windows ahead (100 ns): a change of the volume is heard after this long.
const BUFFER: i64 = 100 * 10_000;
const STEP: Duration = Duration::from_millis(10);
/// The sound may be off the picture by this many frames (50 ms) before it is moved.
const SLACK: i64 = SOUND_RATE as i64 / 20;
/// The volume goes over its whole range in 10 ms: a jump would click.
const RAMP: f32 = 100.0 / SOUND_RATE as f32;
const IEEE_FLOAT: u16 = 3;

enum Order {
    /// Another sound, from its first block on. It is heard from `Begin`.
    Play(Receiver<Vec<f32>>),
    /// The first frame of the picture came on screen then.
    Begin(Instant),
    Stop,
    /// Windows plays through another device now.
    Device,
}

pub struct Sound {
    orders: Sender<Order>,
    level: Arc<AtomicU32>,
    decoder: Option<Running>,
}

impl Sound {
    pub fn new() -> Self {
        let (orders, taken) = mpsc::channel();
        let level = Arc::new(AtomicU32::new(1f32.to_bits()));
        let (told, heard) = (orders.clone(), level.clone());
        std::thread::spawn(move || run(&taken, told, &heard));
        Self { orders, level, decoder: None }
    }

    /// Makes the sound of `path` from `time` on ready; `begin` lets it be heard.
    pub fn play(&mut self, tools: &Tools, path: &Path, time: f64, speed: f64) -> std::io::Result<()> {
        self.stop();
        let (decoder, output) = tools.sound(path, time, speed)?;
        self.decoder = Some(decoder);
        let (sender, blocks) = mpsc::sync_channel(AHEAD);
        std::thread::spawn(move || read(output, &sender));
        let _ = self.orders.send(Order::Play(blocks));
        Ok(())
    }

    pub fn begin(&self, at: Instant) {
        let _ = self.orders.send(Order::Begin(at));
    }

    pub fn stop(&mut self) {
        if self.decoder.take().is_some() {
            let _ = self.orders.send(Order::Stop);
        }
    }

    /// 1 — as loud as in the file.
    pub fn set_level(&self, level: f32) {
        self.level.store(level.to_bits(), Ordering::Relaxed);
    }
}

fn read(mut output: ChildStdout, to: &SyncSender<Vec<f32>>) {
    let mut bytes = vec![0; BLOCK * CHANNELS * size_of::<f32>()];
    loop {
        let mut filled = 0;
        while filled < bytes.len() {
            match output.read(&mut bytes[filled..]) {
                Ok(0) | Err(_) => break,
                Ok(count) => filled += count,
            }
        }
        let whole = filled - filled % (CHANNELS * size_of::<f32>());
        let block: Vec<f32> = bytes[..whole].as_chunks().0.iter().map(|&sample| f32::from_le_bytes(sample)).collect();
        if block.is_empty() || to.send(block).is_err() || filled < bytes.len() {
            return;
        }
    }
}

/// The sound that plays: what is decoded and not handed to Windows yet.
struct Playing {
    blocks: Receiver<Vec<f32>>,
    block: Vec<f32>,
    /// Samples of `block` that are gone.
    used: usize,
    began: Option<Instant>,
    /// Frames of the sound that were played or left out.
    gone: i64,
    /// Something of it has been heard.
    heard: bool,
    ended: bool,
    gain: f32,
}

/// How many frames to leave out (or, below zero, to wait) for the sound to be with the picture. `now`: the frame of the
/// sound that belongs to the moment when what is written now will be heard.
fn correction(now: i64, gone: i64, heard: bool) -> i64 {
    let late = now - gone;
    if heard && late.abs() <= SLACK { 0 } else { late }
}

impl Playing {
    fn new(blocks: Receiver<Vec<f32>>) -> Self {
        Self { blocks, block: Vec::new(), used: 0, began: None, gone: 0, heard: false, ended: false, gain: 0.0 }
    }

    /// The samples that are ready, no more than `most` of them.
    fn next(&mut self, most: usize) -> &[f32] {
        if self.used == self.block.len() {
            match self.blocks.try_recv() {
                Ok(block) => (self.block, self.used) = (block, 0),
                Err(TryRecvError::Empty) => return &[],
                Err(TryRecvError::Disconnected) => {
                    self.ended = true;
                    return &[];
                }
            }
        }
        let from = self.used;
        self.used = self.block.len().min(from + most);
        self.gone += ((self.used - from) / CHANNELS) as i64;
        &self.block[from..self.used]
    }

    /// The next `room` frames for Windows, which has `waiting` of them still to play.
    fn fill(&mut self, waiting: u32, room: u32, level: f32, into: &mut Vec<f32>) {
        into.clear();
        let Some(began) = self.began else { return };
        let now = (began.elapsed().as_secs_f64() * f64::from(SOUND_RATE)) as i64 + i64::from(waiting);
        let mut off = correction(now, self.gone, self.heard);
        while off > 0 {
            let left_out = self.next((off as usize).saturating_mul(CHANNELS)).len() / CHANNELS;
            if left_out == 0 {
                return;
            }
            off -= left_out as i64;
        }
        let most = room as usize * CHANNELS;
        into.resize(most.min(off.unsigned_abs() as usize * CHANNELS), 0.0);
        while into.len() < most {
            let mut gain = self.gain;
            let ready = self.next(most - into.len());
            if ready.is_empty() {
                break;
            }
            for frame in ready.as_chunks::<CHANNELS>().0 {
                gain += (level - gain).clamp(-RAMP, RAMP);
                into.extend(frame.map(|sample| (sample * gain).clamp(-1.0, 1.0)));
            }
            self.gain = gain;
            self.heard = true;
        }
    }
}

/// The way to the loudspeakers. While it is there, stopped or not, Vision is in the volume mixer; stopped, it lets the
/// computer go to sleep.
struct Output {
    client: IAudioClient,
    render: IAudioRenderClient,
    size: u32,
    running: bool,
}

impl Output {
    fn open(devices: &IMMDeviceEnumerator) -> windows::core::Result<Self> {
        let align = (CHANNELS * size_of::<f32>()) as u16;
        let format = WAVEFORMATEX {
            wFormatTag: IEEE_FLOAT,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: SOUND_RATE,
            nAvgBytesPerSec: SOUND_RATE * u32::from(align),
            nBlockAlign: align,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // SAFETY: everything is asked of Windows by its rules: the format lives throughout the call, the services are of
        // a client that is initialized.
        unsafe {
            let client: IAudioClient = devices.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
            let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &format, None)?;
            let session: IAudioSessionControl = client.GetService()?;
            let _ = session.SetDisplayName(w!("Vision"), std::ptr::null());
            if let Ok(exe) = std::env::current_exe() {
                let _ = session.SetIconPath(&HSTRING::from(exe.as_path()), std::ptr::null());
            }
            Ok(Self { render: client.GetService()?, size: client.GetBufferSize()?, client, running: false })
        }
    }

    /// Nothing is heard from now on.
    fn halt(&mut self) {
        if std::mem::take(&mut self.running) {
            // SAFETY: the client is alive.
            unsafe {
                let _ = self.client.Stop();
                let _ = self.client.Reset();
            }
        }
    }

    /// Hands over what has room. `false`: the sound is over.
    fn feed(&mut self, playing: &mut Playing, level: f32, ready: &mut Vec<f32>) -> windows::core::Result<bool> {
        // SAFETY: Windows gives a place for exactly as many frames as are asked for and written.
        unsafe {
            let waiting = self.client.GetCurrentPadding()?;
            playing.fill(waiting, self.size - waiting, level, ready);
            let frames = (ready.len() / CHANNELS) as u32;
            if frames > 0 {
                let place = self.render.GetBuffer(frames)?;
                std::ptr::copy_nonoverlapping(ready.as_ptr().cast::<u8>(), place, size_of_val(&ready[..]));
                self.render.ReleaseBuffer(frames, 0)?;
                if !self.running {
                    self.client.Start()?;
                    self.running = true;
                }
            }
            Ok(!playing.ended || waiting > 0)
        }
    }
}

/// Told by Windows that the sound goes elsewhere: headphones were put in, say.
#[implement(IMMNotificationClient)]
struct Watch(Sender<Order>);

impl IMMNotificationClient_Impl for Watch_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> windows::core::Result<()> {
        if flow == eRender && role == eConsole {
            let _ = self.0.send(Order::Device);
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

fn run(orders: &Receiver<Order>, told: Sender<Order>, level: &AtomicU32) {
    // SAFETY: this thread's own COM and priority; the objects made here are used only here.
    let devices: IMMDeviceEnumerator = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
            Ok(devices) => devices,
            Err(_) => return,
        }
    };
    let watch: IMMNotificationClient = Watch(told).into();
    // SAFETY: `watch` lives as long as the program.
    let _ = unsafe { devices.RegisterEndpointNotificationCallback(&watch) };
    let mut output = Output::open(&devices).ok();
    let mut playing: Option<Playing> = None;
    let mut ready = Vec::new();
    loop {
        let order = if playing.as_ref().is_some_and(|playing| playing.began.is_some()) {
            orders.recv_timeout(STEP)
        } else {
            orders.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match order {
            Ok(Order::Play(blocks)) => {
                match &mut output {
                    Some(output) => output.halt(),
                    None => output = Output::open(&devices).ok(),
                }
                playing = Some(Playing::new(blocks));
            }
            Ok(Order::Begin(at)) => {
                if let Some(playing) = &mut playing {
                    playing.began = Some(at);
                }
            }
            Ok(Order::Stop) => {
                playing = None;
                if let Some(output) = &mut output {
                    output.halt();
                }
            }
            Ok(Order::Device) => output = Output::open(&devices).ok(),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let (Some(now), Some(to)) = (&mut playing, &mut output) else { continue };
        match to.feed(now, f32::from_bits(level.load(Ordering::Relaxed)), &mut ready) {
            Ok(true) => {}
            Ok(false) => {
                to.halt();
                playing = None;
            }
            // The device is gone or works another way now. With none at all, Windows tells when there is one.
            Err(_) => output = Output::open(&devices).ok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(blocks: &[&[f32]]) -> Playing {
        let (sender, receiver) = mpsc::sync_channel(8);
        for block in blocks {
            sender.send(block.to_vec()).unwrap();
        }
        Playing::new(receiver)
    }

    #[test]
    fn the_sound_begins_where_the_picture_is_and_then_moves_only_when_it_is_far_off() {
        assert_eq!(correction(4_000, 0, false), 4_000);
        assert_eq!(correction(-30, 0, false), -30);
        assert_eq!(correction(9_000, 9_000 - SLACK, true), 0);
        assert_eq!(correction(9_000, 9_000 + SLACK, true), 0);
        assert_eq!(correction(9_000, 9_000 - SLACK - 1, true), SLACK + 1);
    }

    #[test]
    fn nothing_is_taken_before_the_picture_and_the_end_is_noticed() {
        let mut sound = playing(&[&[1.0; 8], &[1.0; 4]]);
        let mut ready = Vec::new();
        sound.fill(0, 100, 1.0, &mut ready);
        assert!(ready.is_empty() && sound.gone == 0 && !sound.ended);

        // Heard already: a small difference from the picture is left as it is.
        (sound.began, sound.heard) = (Some(Instant::now()), true);
        sound.fill(0, 5, 1.0, &mut ready);
        assert_eq!((ready.len(), sound.gone, sound.ended), (10, 5, false));
        // It grows from silence without a jump.
        assert!(ready.is_sorted() && ready[0] > 0.0 && ready[0] <= RAMP);
        sound.fill(0, 5, 1.0, &mut ready);
        assert_eq!((ready.len(), sound.gone, sound.ended), (2, 6, true));
    }

    #[test]
    fn what_is_late_is_left_out() {
        let long = vec![0.5; 2 * 48_000];
        let mut sound = playing(&[&long]);
        sound.began = Instant::now().checked_sub(Duration::from_millis(500));
        let mut ready = Vec::new();
        sound.fill(0, 100, 1.0, &mut ready);
        assert_eq!(ready.len(), 200);
        assert!((24_100..30_000).contains(&sound.gone), "{}", sound.gone);
    }
}
