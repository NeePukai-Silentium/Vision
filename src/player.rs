//! The player: opens a video, shows its frames by the clock with the sound beside them, and keeps what belongs to it —
//! the folder's list, the pictures of the seek bar, the edit.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel};

use crate::color::{self, Grade};
use crate::edit::{Edit, Frame, Moment, Press};
use crate::editor::presets::PRESETS;
use crate::folder::{self, file_name};
use crate::leave::{Leave, leave};
use crate::sound::Sound;
use crate::video::compress::even;
use crate::video::{FramePipe, Media, Tools};
use crate::{
    FilterView, FolderItem, MainWindow, Settings, Theme, aspect, clock, compress, recent, resume, shell_picture, show_recent, silentium, subtitles,
    task, thumbs, toast,
};

/// No frame from FFmpeg for this long: something is wrong, and the user is told. A sleeping disk alone takes ten seconds.
const FRAME_PATIENCE: Duration = Duration::from_secs(30);
/// The next frame takes longer than this: the window shows that it is being loaded.
const NOTICED: Duration = Duration::from_millis(350);
/// The blurred fill is made again every this many frames.
const BACKDROP_EVERY: u64 = 6;
/// The next piece of the edit starts being read this long before its turn (seconds).
const AHEAD: f64 = 1.2;
/// While it plays, the place is written down this often: Windows may turn off without asking.
const NOTE_EVERY: Duration = Duration::from_secs(10);
/// So many frames of the track are made at a time.
const FRAME_MAKERS: usize = 2;
/// A jump to the start can be taken back for this long.
const REWIND_KEPT: Duration = Duration::from_secs(10);
/// The page of the edit with the filters.
const FILTERS: i32 = 1;
/// How wide the samples of the filters are.
const SAMPLE_WIDTH: u32 = 128;

/// Smooth scaling of RGBA pixels (bilinear).
pub fn scaled(pixels: &[u8], width: u32, height: u32, to_width: u32, to_height: u32) -> Option<Vec<u8>> {
    let source = fast_image_resize::images::Image::from_vec_u8(width, height, pixels.to_vec(), PixelType::U8x4).ok()?;
    let mut target = fast_image_resize::images::Image::new(to_width.max(1), to_height.max(1), PixelType::U8x4);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    Resizer::new().resize(&source, &mut target, &options).ok()?;
    Some(target.into_vec())
}

/// The blurred fill at the sides of the video: the frame shrunk to a few dozen pixels, then smoothly grown back to
/// a size the window stretches without steps.
pub fn backdrop(frame: &SharedPixelBuffer<Rgba8Pixel>) -> Option<Image> {
    let (width, height) = (frame.width(), frame.height());
    if width == 0 || height == 0 {
        return None;
    }
    let small = (24, ((24 * height) / width).max(2));
    let tiny = scaled(frame.as_bytes(), width, height, small.0, small.1)?;
    let large = (256, ((256 * height) / width).max(2));
    let soft = scaled(&tiny, small.0, small.1, large.0, large.1)?;
    Some(Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&soft, large.0, large.1)))
}

/// The small picture of a video that is at hand before the video is read: the frame it was left at, or Explorer's.
fn small_picture(path: &Path) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    recent::saved_thumb(path).or_else(|| shell_picture::of(path, 256))
}

/// The same picture for the whole window, grown smoothly.
fn placeholder(path: &Path) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let small = small_picture(path)?;
    let (width, height) = (small.width(), small.height());
    let grown = (640, (640 * height / width.max(1)).max(2));
    let pixels = scaled(small.as_bytes(), width, height, grown.0, grown.1)?;
    Some(SharedPixelBuffer::clone_from_slice(&pixels, grown.0, grown.1))
}

/// A frame of the track, `size` large.
fn track_frame(tools: &Tools, path: &Path, media: Media, moment: Moment, size: (u32, u32)) -> Option<Frame> {
    let time = moment.time as f64 / 1000.0;
    let sized = |pixels: &[u8], width, height| Some(Frame::clone_from_slice(&scaled(pixels, width, height, size.0, size.1)?, size.0, size.1));
    if moment.rough
        && let Ok((pixels, width, height)) = tools.keyframe(path, time, media, size.0.max(16))
    {
        return sized(&pixels, width, height);
    }
    // The very last frames often decode to nothing, so a little earlier too.
    let frame = 1.0 / Tools::frame_rate(media);
    let back = if moment.last { [frame, 0.3, 1.0, 2.5] } else { [0.0, 0.3, 1.0, 2.5] };
    back.into_iter().find_map(|back| {
        let pipe = tools.video_scaled(path, (time - back).max(0.0), media, true, (320, 180), 60.0).ok()?;
        let pixels = pipe.frames.recv_timeout(Duration::from_secs(20)).ok()?;
        sized(&pixels, pipe.width, pipe.height)
    })
}

/// While `awake`, Windows doesn't turn the screen off.
fn keep_awake(awake: bool) {
    use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
    let state = if awake { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    // SAFETY: only this thread's own wish is set; it goes with the thread.
    unsafe { SetThreadExecutionState(state) };
}

/// It goes on as soon as FFmpeg is here.
pub enum Awaited {
    Open(PathBuf, bool, Opening),
    /// The video on the screen: from this place, playing or standing.
    Place(f64, bool),
}

/// Who opens a video.
#[derive(Clone, Copy, PartialEq)]
pub enum Opening {
    /// Vision was started with it, from Explorer: the window takes its size.
    Started,
    /// The user chose it in the open window, which keeps its size.
    Chosen,
    /// It was paged to in the player: it doesn't go to the recent list.
    Paged,
    /// It was just written here, a copy or in place of the original.
    Saved,
}

/// When the first frame of a pipe was shown, and where in the file it was.
struct Clock {
    started: Instant,
    from: f64,
}

/// What the frame timer asks for after a tick.
enum Next {
    Nothing,
    /// Play again from here (repeat).
    Play(f64),
    /// Show the frame here instead (a still at the very end gave nothing).
    Still(f64),
    /// The piece of the edit has ended: on with this one.
    Clip(usize),
    /// The video has ended and the next one of the folder starts by itself.
    Following,
}

pub struct Player {
    pub ui: slint::Weak<MainWindow>,
    pub tools: Option<Tools>,
    /// What the user asked for when there was no FFmpeg for it.
    pub awaited: Option<Awaited>,
    pub path: PathBuf,
    pub media: Option<Media>,
    pipe: Option<FramePipe>,
    /// Where the pipe starts in the file and how many frames came out of it.
    pipe_from: f64,
    received: u64,
    clock: Option<Clock>,
    waiting_since: Instant,
    sound: Sound,
    timer: Timer,
    pub seek_timer: Timer,
    pub pending_seek: f64,
    /// While the seek bar is dragged: whether to play again once it's let go.
    pub scrub_resume: Option<bool>,
    /// Where the video was before it went to its start, and when that was.
    rewound: Option<(f64, Instant)>,
    pub current: f64,
    pub playing: bool,
    pub muted: bool,
    pub speed: f64,
    pub repeat: bool,
    pub settings: Settings,
    /// Another number for every video opened.
    pub generation: u64,
    pub resume: resume::Resume,
    resume_toast: Timer,
    noted: Instant,
    pub subtitles: subtitles::Subtitles,
    pub subtitles_enabled: bool,
    /// The window takes the proportions of each video (not off screen).
    fit: bool,
    /// The window filled the screen when Vision was started with a video: it takes the proportions when it is a window again.
    refit: bool,
    /// The frame on screen without the colors of the edit (for painting it again and for the recent list).
    pub last_frame: Option<SharedPixelBuffer<Rgba8Pixel>>,
    shown_frames: u64,
    /// The videos of the folder and their lengths, as they are read (once the list has been on screen).
    pub files: Vec<PathBuf>,
    folder_rows: Rc<VecModel<FolderItem>>,
    lengths: Vec<Option<f64>>,
    lengths_asked: bool,
    lengths_from: Option<Receiver<(u64, usize, f64)>>,
    /// The pictures of the seek bar, as they are made; the thread stops when the generation changes.
    thumbs: Vec<Option<Image>>,
    thumbs_from: Option<Receiver<thumbs::Thumb>>,
    thumbs_generation: Arc<AtomicU64>,
    thumbs_timer: Timer,
    background: Timer,
    pub recent: recent::Recent,

    // ---- The edit ----
    pub edit: Edit,
    pub editing: bool,
    /// Where the user goes once the question about the edit is answered or its file is written.
    pub leaving: Option<Leave>,
    /// The colors of the edit, worked out for the look they are of.
    grade: (color::Look, Option<Grade>),
    /// The piece that plays.
    clip: usize,
    /// The next piece, read ahead: where it starts (ms).
    ahead: Option<(u64, FramePipe)>,
    frames_busy: usize,
    sweep_timer: Timer,
}

impl Player {
    pub fn new(window: &MainWindow, tools: Option<Tools>, settings: Settings, recent: recent::Recent, fit: bool) -> Self {
        let folder_rows = Rc::new(VecModel::default());
        window.set_folder(ModelRc::from(folder_rows.clone()));
        Self {
            ui: window.as_weak(),
            tools,
            awaited: None,
            path: PathBuf::new(),
            media: None,
            pipe: None,
            pipe_from: 0.0,
            received: 0,
            clock: None,
            waiting_since: Instant::now(),
            sound: Sound::new(),
            timer: Timer::default(),
            seek_timer: Timer::default(),
            pending_seek: 0.0,
            scrub_resume: None,
            rewound: None,
            current: 0.0,
            playing: false,
            muted: false,
            speed: 1.0,
            repeat: false,
            settings,
            generation: 0,
            resume: resume::Resume::load(),
            resume_toast: Timer::default(),
            noted: Instant::now(),
            subtitles: subtitles::Subtitles::default(),
            subtitles_enabled: true,
            fit,
            refit: false,
            last_frame: None,
            shown_frames: 0,
            files: Vec::new(),
            folder_rows,
            lengths: Vec::new(),
            lengths_asked: false,
            lengths_from: None,
            thumbs: Vec::new(),
            thumbs_from: None,
            thumbs_generation: Arc::new(AtomicU64::new(0)),
            thumbs_timer: Timer::default(),
            background: Timer::default(),
            recent,
            edit: Edit::default(),
            editing: false,
            leaving: None,
            grade: Default::default(),
            clip: 0,
            ahead: None,
            frames_busy: 0,
            sweep_timer: Timer::default(),
        }
    }

    /// Whether FFmpeg is where it was found: the user may have removed it since. Then another one of this PC is taken; if
    /// there is none, it is downloaded, and `awaited` goes on after that.
    pub fn has_tools(player: &Rc<RefCell<Self>>) -> bool {
        let window = {
            let mut state = player.borrow_mut();
            if state.tools.as_ref().is_some_and(Tools::is_there) {
                return true;
            }
            let Some(window) = state.ui.upgrade() else { return false };
            // It is on its way.
            if window.get_tools_progress() >= 0.0 {
                return false;
            }
            state.tools = Tools::discover();
            if state.tools.is_some() {
                return true;
            }
            window
        };
        if window.get_opened() {
            toast(&window, "FFmpeg больше нет на компьютере, он скачивается снова", true);
        }
        window.invoke_fetch_tools();
        false
    }

    // ---- Opening ----

    /// The window goes to the player at once, with a small picture of the video and a sign that it is being loaded;
    /// the file is read meanwhile.
    pub fn open(player: &Rc<RefCell<Self>>, path: PathBuf, editing: bool, opening: Opening) {
        if !Self::has_tools(player) {
            // The start page shows how the download goes.
            Self::go_home(player);
            player.borrow_mut().awaited = Some(Awaited::Open(path, editing, opening));
            return;
        }
        let (tools, generation) = {
            let mut state = player.borrow_mut();
            let (Some(window), Some(tools)) = (state.ui.upgrade(), state.tools.clone()) else { return };
            state.save_position();
            state.stop();
            state.forget_video();
            state.path = path.clone();
            // The speed stays only from one video of the folder to the next.
            if matches!(opening, Opening::Started | Opening::Chosen) {
                state.speed = 1.0;
            }
            state.show_name(&window);
            window.set_loading(true);
            window.set_frame(Image::default());
            window.set_backdrop(Image::default());
            window.set_subtitle_text("".into());
            window.set_position(0.0);
            window.set_duration(0.001);
            window.set_resume_shown(false);
            window.set_renaming(false);
            window.set_menu_open(false);
            window.set_settings_shown(false);
            window.set_editing(false);
            // Only the edit that is being written waits for its file.
            window.set_tools_locked(false);
            state.editing = false;
            window.set_opened(true);
            (tools, state.generation)
        };
        let (weak, file) = (Rc::downgrade(player), path.clone());
        task::run(
            move || placeholder(&file),
            move |picture| {
                let (Some(Some(picture)), Some(player)) = (picture, weak.upgrade()) else { return };
                let state = player.borrow();
                if let Some(window) = state.ui.upgrade()
                    && state.generation == generation
                    && state.shown_frames == 0
                {
                    if state.settings.blur
                        && let Some(fill) = backdrop(&picture)
                    {
                        window.set_backdrop(fill);
                    }
                    window.set_frame(Image::from_rgba8(picture));
                }
            },
        );
        let weak = Rc::downgrade(player);
        task::run(
            move || {
                let media = match tools.probe(&path) {
                    Ok(media) => media,
                    Err(error) => return Err((error, path.exists())),
                };
                Ok((media, subtitles::Subtitles::adjacent(&path)))
            },
            move |answer| {
                let Some(player) = weak.upgrade() else { return };
                if player.borrow().generation != generation {
                    return;
                }
                let failed = match answer {
                    Some(Ok((media, subtitles))) => {
                        let mut state = player.borrow_mut();
                        let Some(window) = state.ui.upgrade() else { return };
                        if matches!(opening, Opening::Started | Opening::Chosen) {
                            let path = state.path.clone();
                            for stale in state.recent.remember(&path, media.duration) {
                                let _ = std::fs::remove_file(stale);
                            }
                            state.recent.save();
                        }
                        Ok(state.opened(&window, media, subtitles, editing, opening))
                    }
                    Some(Err((error, there))) => Err((error.to_string(), there)),
                    None => Err(("проверка оборвалась".to_string(), true)),
                };
                let position = match failed {
                    Ok(position) => position,
                    Err((reason, there)) => {
                        let path = player.borrow().path.clone();
                        let message = if there {
                            format!("Не удалось открыть «{}»: {reason}", file_name(&path))
                        } else {
                            player.borrow_mut().forget_file(&path);
                            format!("«{}» больше нет на прежнем месте", file_name(&path))
                        };
                        Self::go_home(&player);
                        if let Some(window) = player.borrow().ui.upgrade() {
                            toast(&window, message, true);
                        }
                        return;
                    }
                };
                Self::play_at(&player, position, !editing);
                Self::read_folder(&player);
                if editing {
                    Self::start_edit(&player);
                }
            },
        );
    }

    /// The file was removed or moved: it leaves the lists.
    fn forget_file(&mut self, path: &Path) {
        self.recent.forget(&[path.to_owned()]);
        self.recent.save();
        self.resume.forget(path);
        let _ = self.resume.save();
    }

    /// Another video stands under the same name now.
    pub fn file_replaced(&mut self) {
        self.media = None;
        self.resume.forget(&self.path);
    }

    /// Back to the start page; the place in the video is kept.
    pub fn go_home(player: &Rc<RefCell<Self>>) {
        let window = {
            let mut state = player.borrow_mut();
            let Some(window) = state.ui.upgrade() else { return };
            state.save_position();
            state.stop();
            state.forget_video();
            state.hide_resume();
            state.path = PathBuf::new();
            state.editing = false;
            window
        };
        window.set_editing(false);
        window.set_tools_locked(false);
        window.set_menu_open(false);
        window.set_info_shown(false);
        window.set_renaming(false);
        window.set_loading(false);
        window.set_opened(false);
        window.set_file_name("".into());
        window.set_frame(Image::default());
        window.set_backdrop(Image::default());
        show_recent(&window, player);
    }

    /// Nothing of the video before this one stays: its threads stop, its pictures go.
    fn forget_video(&mut self) {
        self.generation += 1;
        self.thumbs_generation.store(self.generation, Ordering::Relaxed);
        self.thumbs_timer.stop();
        self.thumbs = Vec::new();
        self.thumbs_from = None;
        self.media = None;
        self.scrub_resume = None;
        self.rewound = None;
        self.seek_timer.stop();
        self.last_frame = None;
        self.shown_frames = 0;
        self.edit = Edit::default();
        self.grade = Default::default();
        self.frames_busy = 0;
        if let Some(window) = self.ui.upgrade() {
            window.set_has_preview(false);
        }
    }

    /// The name of the video without its extension.
    pub fn stem(&self) -> String {
        self.path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
    }

    /// Its format, by the extension: «MP4».
    pub fn format(&self) -> String {
        self.path.extension().unwrap_or_default().to_string_lossy().to_uppercase()
    }

    fn show_name(&self, window: &MainWindow) {
        window.set_file_name(file_name(&self.path).into());
        window.set_new_name("".into());
        window.set_unsaved(false);
        let folder = self.path.parent().unwrap_or(Path::new(""));
        let name = folder.file_name().map_or_else(|| folder.display().to_string(), |name| name.to_string_lossy().into_owned());
        window.set_folder_name(name.into());
        window.set_folder_path(folder.display().to_string().into());
    }

    /// The file is read. Returns where to start.
    fn opened(&mut self, window: &MainWindow, media: Media, subtitles: subtitles::Subtitles, editing: bool, opening: Opening) -> f64 {
        self.media = Some(media);
        let saved = (!editing && self.settings.resume).then(|| self.resume.position(&self.path, media.duration)).flatten();
        self.current = saved.unwrap_or(0.0);
        self.subtitles = subtitles;
        self.subtitles_enabled = !self.subtitles.is_empty();
        self.show_resume(window, saved);
        let (width, height) = even(media.width, media.height);
        self.edit = Edit::new((media.duration * 1000.0).round() as u64, media.width as f32 / media.height as f32, Press::of(width, height, media.audio));
        window.set_custom_frame(false);
        window.set_keep_ratio(true);
        // The track leaves room for it.
        window.set_has_audio(media.audio);
        window.set_clips(ModelRc::from(self.edit.model()));
        window.set_video_width(media.width as i32);
        window.set_duration(media.duration as f32);
        window.set_position(self.current as f32);
        self.editing = editing;
        window.set_editing(editing);
        self.show_edit(window);
        if self.fit {
            self.refit = opening == Opening::Started && !fit_window(window, media, false);
        }
        self.noted = Instant::now();
        self.current
    }

    /// The window is a window again after it filled the screen.
    pub fn window_restored(&mut self) {
        if let (true, Some(window), Some(media)) = (self.refit, self.ui.upgrade(), self.media) {
            self.refit = !fit_window(&window, media, true);
        }
    }

    // ---- The folder ----

    /// The other videos of the folder, read in a thread: a folder on a slow disk doesn't hold the window up.
    fn read_folder(player: &Rc<RefCell<Self>>) {
        let (folder, generation) = {
            let state = player.borrow();
            let Some(folder) = state.path.parent().map(Path::to_path_buf) else { return };
            (folder, state.generation)
        };
        let weak = Rc::downgrade(player);
        task::run(
            move || folder::videos(&folder),
            move |files| {
                let (Some(files), Some(player)) = (files, weak.upgrade()) else { return };
                let mut state = player.borrow_mut();
                if state.generation != generation {
                    return;
                }
                if files != state.files {
                    state.lengths = vec![None; files.len()];
                    state.files = files;
                    state.lengths_asked = false;
                    state.lengths_from = None;
                }
                let current = state.files.iter().position(|path| path == &state.path);
                if let (Some(index), Some(media)) = (current, state.media) {
                    state.lengths[index] = Some(media.duration);
                }
                let Some(window) = state.ui.upgrade() else { return };
                state.show_folder(&window);
                drop(state);
                if window.get_list_open() {
                    Self::read_lengths(&player);
                }
            },
        );
    }

    /// The lengths of the folder's videos: only for a list somebody looks at.
    pub fn read_lengths(player: &Rc<RefCell<Self>>) {
        {
            let mut state = player.borrow_mut();
            let Some(tools) = state.tools.clone() else { return };
            if state.lengths_asked || state.files.len() < 2 {
                return;
            }
            state.lengths_asked = true;
            let (send, receive) = mpsc::channel();
            folder::probe_lengths(tools, state.files.clone(), state.generation, send);
            state.lengths_from = Some(receive);
        }
        Self::start_background(player);
    }

    fn show_folder(&self, window: &MainWindow) {
        let items: Vec<FolderItem> = self
            .files
            .iter()
            .zip(&self.lengths)
            .map(|(path, length)| {
                let known = self.recent.get(path);
                FolderItem {
                    name: file_name(path).into(),
                    duration: length.or(known.map(|entry| entry.duration)).map(clock).unwrap_or_default().into(),
                    progress: self.resume.progress(path).map_or(-1.0, |p| p as f32),
                }
            })
            .collect();
        // Changed rows only, so the list under the mouse stays quiet.
        if items.len() == self.folder_rows.row_count() {
            for (index, item) in items.into_iter().enumerate() {
                if self.folder_rows.row_data(index).as_ref() != Some(&item) {
                    self.folder_rows.set_row_data(index, item);
                }
            }
        } else {
            self.folder_rows.set_vec(items);
        }
        window.set_folder_count(format!("{} видео", self.files.len()).into());
        window.set_folder_current(self.files.iter().position(|path| path == &self.path).map_or(-1, |index| index as i32));
    }

    /// The next or the previous video of the folder, in Explorer's order; the ones removed meanwhile are passed over.
    pub fn neighbor(&self, step: i32) -> Option<PathBuf> {
        let mut at = self.path.clone();
        loop {
            at = folder::neighbor(&self.files, &at, step)?;
            if at.is_file() {
                return Some(at);
            }
        }
    }

    // ---- The pictures of the seek bar ----

    /// The pictures of the seek bar for this video, made in the background. Not at once: the video itself comes first.
    pub fn start_thumbs(player: &Rc<RefCell<Self>>) {
        let weak = Rc::downgrade(player);
        let state = player.borrow();
        if !state.settings.thumbs || !state.thumbs.is_empty() {
            return;
        }
        state.thumbs_timer.start(TimerMode::SingleShot, Duration::from_millis(1200), move || {
            let Some(player) = weak.upgrade() else { return };
            {
                let mut state = player.borrow_mut();
                let (Some(window), Some(media), Some(tools)) = (state.ui.upgrade(), state.media, state.tools.clone()) else { return };
                if media.duration <= 0.0 {
                    return;
                }
                state.thumbs = vec![None; thumbs::count(media.duration)];
                window.set_preview_ratio(media.width as f32 / media.height.max(1) as f32);
                let (send, receive) = mpsc::channel();
                thumbs::start(tools, state.path.clone(), media, state.generation, state.thumbs_generation.clone(), send);
                state.thumbs_from = Some(receive);
            }
            Self::start_background(&player);
        });
    }

    /// Takes what the background threads made (pictures, lengths) while there is any to come.
    fn start_background(player: &Rc<RefCell<Self>>) {
        let owner = Rc::downgrade(player);
        player.borrow().background.start(TimerMode::Repeated, Duration::from_millis(120), move || {
            let Some(player) = owner.upgrade() else { return };
            let mut state = player.borrow_mut();
            let Some(window) = state.ui.upgrade() else { return };
            let generation = state.generation;
            let (made, thumbs_done) = drain(state.thumbs_from.as_ref());
            for thumb in made.into_iter().filter(|thumb| thumb.generation == generation) {
                if let Some(place) = state.thumbs.get_mut(thumb.index) {
                    *place = Some(Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&thumb.pixels, thumb.width, thumb.height)));
                }
            }
            if thumbs_done {
                state.thumbs_from = None;
            }
            let (read, lengths_done) = drain(state.lengths_from.as_ref());
            let changed = !read.is_empty();
            for (_, index, seconds) in read {
                if let Some(place) = state.lengths.get_mut(index) {
                    *place = Some(seconds);
                }
            }
            if lengths_done {
                state.lengths_from = None;
            }
            if changed {
                state.show_folder(&window);
            }
            if state.thumbs_from.is_none() && state.lengths_from.is_none() {
                state.background.stop();
            }
        });
    }

    /// The picture of the seek bar nearest to `time`, for the hint.
    pub fn preview_at(&self, window: &MainWindow, time: f64) {
        let Some(media) = self.media else { return };
        let ready: Vec<bool> = self.thumbs.iter().map(Option::is_some).collect();
        match thumbs::nearest(&ready, media.duration, time).and_then(|index| self.thumbs[index].clone()) {
            Some(picture) => {
                window.set_preview(picture);
                window.set_has_preview(true);
            }
            None => window.set_has_preview(false),
        }
    }

    // ---- Remembering ----

    /// The frame of the recent list: the frame on screen, small, next to the list. `wait`: the app is closing.
    fn save_thumb(&self, wait: bool) {
        if self.recent.get(&self.path).is_none() {
            return;
        }
        let (Some(frame), Some(target)) = (self.last_frame.clone(), recent::thumb_path(&self.path)) else { return };
        let work = std::thread::spawn(move || {
            let (width, height) = (recent::THUMB_WIDTH, ((recent::THUMB_WIDTH * frame.height()) / frame.width().max(1)).max(2));
            let Some(pixels) = scaled(frame.as_bytes(), frame.width(), frame.height(), width, height) else { return };
            let Some(picture) = image::RgbaImage::from_raw(width, height, pixels) else { return };
            if let Some(folder) = target.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            let _ = picture.save_with_format(&target, image::ImageFormat::Png);
        });
        if wait {
            let _ = work.join();
        }
    }

    fn show_resume(&mut self, window: &MainWindow, saved: Option<f64>) {
        self.resume_toast.stop();
        window.set_resume_shown(saved.is_some());
        if let Some(at) = saved {
            window.set_resumed_at(clock(at).into());
            let weak = self.ui.clone();
            self.resume_toast.start(TimerMode::SingleShot, Duration::from_secs(4), move || {
                if let Some(window) = weak.upgrade() {
                    window.set_resume_shown(false);
                }
            });
        }
    }

    pub fn hide_resume(&self) {
        self.resume_toast.stop();
        if let Some(window) = self.ui.upgrade() {
            window.set_resume_shown(false);
        }
    }

    /// Writes down where the video is now.
    pub fn note_position(&mut self) {
        self.noted = Instant::now();
        if let Some(media) = self.media {
            self.resume.remember(&self.path, self.current, media.duration);
            let _ = self.resume.save();
        }
    }

    fn save_position(&mut self) {
        if self.media.is_some() {
            self.note_position();
            self.save_thumb(false);
        }
    }

    /// The window is closing.
    pub fn close(&mut self) {
        self.note_position();
        self.save_thumb(true);
        self.stop();
    }

    // ---- Playing ----

    pub fn stop(&mut self) {
        self.timer.stop();
        self.pipe.take();
        self.ahead.take();
        self.sound.stop();
        self.clock = None;
        self.playing = false;
        keep_awake(false);
        if let Some(window) = self.ui.upgrade() {
            window.set_playing(false);
            if self.shown_frames > 0 {
                window.set_loading(false);
            }
        }
    }

    /// To the start; `rewind_back` returns.
    pub fn rewind(player: &Rc<RefCell<Self>>) {
        let (from, playing) = (player.borrow().current, player.borrow().playing);
        Self::play_at(player, 0.0, playing);
        player.borrow_mut().rewound = Some((from, Instant::now()));
    }

    /// Back to where the video was before `rewind`: soon after it, while the video has not come there by itself or gone
    /// elsewhere. `false`: there is nothing to return to.
    pub fn rewind_back(player: &Rc<RefCell<Self>>) -> bool {
        let (kept, current, playing) = {
            let mut state = player.borrow_mut();
            (state.rewound.take(), state.current, state.playing)
        };
        let Some((from, _)) = kept.filter(|(from, since)| since.elapsed() < REWIND_KEPT && current < *from) else { return false };
        Self::play_at(player, from, playing);
        true
    }

    /// The speed of the player; the edit is always seen as it will be saved.
    pub fn pace(&self) -> f64 {
        if self.editing { 1.0 } else { self.speed }
    }

    /// How much louder than the video is the sound is made, in percent.
    pub fn gain(&self) -> u32 {
        if self.editing { 100 } else { self.settings.gain }
    }

    /// Shows the video from `position`: playing, or only that frame.
    pub fn play_at(player: &Rc<RefCell<Self>>, position: f64, playing: bool) {
        {
            // Gone elsewhere (and not only paused): the way back from the start is over.
            let mut state = player.borrow_mut();
            if (state.current - position).abs() > 0.3 {
                state.rewound = None;
            }
        }
        Self::start(player, position, playing, None);
    }

    /// `ready`: the frames from `position` on, being read already.
    fn start(player: &Rc<RefCell<Self>>, position: f64, playing: bool, ready: Option<FramePipe>) {
        if !Self::has_tools(player) {
            let mut state = player.borrow_mut();
            state.stop();
            state.awaited = Some(Awaited::Place(position, playing));
            return;
        }
        let mut state = player.borrow_mut();
        let (Some(media), Some(tools), Some(window)) = (state.media, state.tools.clone(), state.ui.upgrade()) else { return };
        state.stop();
        let fps = Tools::frame_rate(media);
        state.current = position.clamp(0.0, (media.duration - 1.0 / fps).max(0.0));
        if !window.get_scrubbing() {
            window.set_position(state.current as f32);
        }
        state.clip = state.edit.place_of((state.current * 1000.0).round() as u64).map_or(0, |(clip, _)| clip);
        state.show_playhead(&window);
        let pipe = match ready {
            Some(pipe) => Ok(pipe),
            None => tools.video(&state.path, state.current, media, !playing),
        };
        match pipe {
            Ok(pipe) => state.pipe = Some(pipe),
            Err(error) => {
                window.set_loading(false);
                toast(&window, format!("FFmpeg не запустился: {error}"), true);
                return;
            }
        }
        state.pipe_from = state.current;
        state.received = 0;
        state.waiting_since = Instant::now();
        state.playing = playing;
        keep_awake(playing);
        window.set_playing(playing);
        if playing {
            state.start_sound();
        }
        let owner = Rc::downgrade(player);
        let interval = Duration::from_millis(((500.0 / fps) as u64).clamp(4, 16));
        state.timer.start(TimerMode::Repeated, interval, move || {
            let Some(player) = owner.upgrade() else { return };
            let next = player.borrow_mut().tick();
            match next {
                Next::Nothing => {}
                Next::Play(at) => Player::play_at(&player, at, true),
                Next::Still(at) => Player::play_at(&player, at, false),
                Next::Clip(index) => Player::play_clip(&player, index),
                Next::Following => {
                    let next = player.borrow().neighbor(1);
                    if let Some(path) = next {
                        leave(&player, Leave::Open(path, Opening::Paged));
                    }
                }
            }
            if player.borrow().shown_frames == 1 {
                Player::start_thumbs(&player);
            }
        });
    }

    /// The next piece of the edit, or its end.
    fn play_clip(player: &Rc<RefCell<Self>>, index: usize) {
        let (start, ready) = {
            let mut state = player.borrow_mut();
            let clips = &state.edit.timeline.clips;
            let clip = clips.get(index).copied();
            let Some(clip) = clip else {
                state.stop();
                return;
            };
            (clip.start, state.ahead.take().filter(|(start, _)| *start == clip.start).map(|(_, pipe)| pipe))
        };
        Self::start(player, start as f64 / 1000.0, true, ready);
    }

    /// The sound from the place where the video is; it is heard with the first frame.
    fn start_sound(&mut self) {
        self.show_volume();
        let (Some(media), Some(tools)) = (self.media, &self.tools) else { return };
        if !media.audio {
            return;
        }
        let speed = self.pace();
        if let Err(error) = self.sound.play(tools, &self.path, self.current, speed)
            && let Some(window) = self.ui.upgrade()
        {
            toast(&window, format!("Звук не запустился: {error}"), true);
        }
    }

    /// The sound is as loud as the user wants it now.
    pub fn show_volume(&self) {
        self.sound.set_level(if self.muted { 0.0 } else { self.settings.volume * self.gain() as f32 / 10_000.0 });
    }

    /// Shows the frame that is due by the clock (frames that are late are skipped) and notices the end and the
    /// failures of the pipe.
    fn tick(&mut self) -> Next {
        let (Some(window), Some(media)) = (self.ui.upgrade(), self.media) else { return Next::Nothing };
        let Some(pipe) = &self.pipe else { return Next::Nothing };
        let fps = pipe.fps;
        let pace = self.pace();
        let now = Instant::now();
        let mut latest = None;
        let mut ended = false;
        // The edit plays piece after piece: this one ends here.
        let mut clip_over = false;
        loop {
            let time = self.pipe_from + self.received as f64 / fps;
            match &self.clock {
                Some(clock) => {
                    let due = clock.from + now.duration_since(clock.started).as_secs_f64() * pace;
                    if time > due {
                        break;
                    }
                }
                None if latest.is_some() => break,
                None => {}
            }
            if self.editing && self.playing && self.received > 0
                && let Some(clip) = self.edit.timeline.clips.get(self.clip)
                && time >= clip.end as f64 / 1000.0 - 0.5 / fps
            {
                // Cut here and nothing moved: it plays on.
                if self.edit.timeline.clips.get(self.clip + 1).is_some_and(|next| next.start == clip.end) {
                    self.clip += 1;
                    continue;
                }
                clip_over = true;
                break;
            }
            match pipe.frames.try_recv() {
                Ok(frame) => {
                    latest = Some(frame);
                    self.received += 1;
                    if self.clock.is_none() && self.playing {
                        // The clock starts with the first frame on screen.
                        self.clock = Some(Clock { started: now, from: self.pipe_from });
                        self.sound.begin(now);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    ended = true;
                    break;
                }
            }
        }
        let (width, height, errors) = (pipe.width, pipe.height, pipe.errors.clone());
        if let Some(frame) = latest {
            self.last_frame = Some(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&frame, width, height));
            self.show_frame(&window);
            self.shown_frames += 1;
            window.set_loading(false);
            self.current = (self.pipe_from + (self.received - 1) as f64 / fps).min(media.duration);
            if !window.get_scrubbing() {
                window.set_position(self.current as f32);
            }
            self.show_subtitles(&window);
            self.show_playhead(&window);
            if !self.playing {
                // A still: one frame is all.
                self.pipe.take();
                self.timer.stop();
                self.show_samples(&window);
            } else {
                if self.editing {
                    self.read_ahead(media);
                }
                if self.noted.elapsed() > NOTE_EVERY {
                    self.note_position();
                }
            }
            return if clip_over { Next::Clip(self.clip + 1) } else { Next::Nothing };
        }
        if clip_over || ended && self.editing && self.playing && self.received > 0 {
            return Next::Clip(self.clip + 1);
        }
        if ended {
            let was_playing = self.playing;
            let nothing_shown = self.received == 0;
            let from = self.pipe_from;
            self.stop();
            if nothing_shown {
                if !was_playing && from > 1.0 && from > media.duration - 3.0 {
                    // The very last frames often decode to nothing: show one a little earlier.
                    return Next::Still((from - 2.0).max(0.0));
                }
                // FFmpeg's messages come a moment after it ends.
                let weak = self.ui.clone();
                Timer::single_shot(Duration::from_millis(300), move || {
                    let Some(window) = weak.upgrade() else { return };
                    window.set_loading(false);
                    let text = errors.lock().map(|text| text.clone()).unwrap_or_default();
                    let message =
                        if text.is_empty() { "FFmpeg не отдал ни одного кадра".to_string() } else { format!("Не удалось показать видео: {text}") };
                    toast(&window, message, true);
                });
                return Next::Nothing;
            }
            // The end of the video.
            if was_playing && self.repeat {
                return Next::Play(0.0);
            }
            if was_playing && self.settings.autoplay && self.neighbor(1).is_some() {
                return Next::Following;
            }
            return Next::Nothing;
        }
        if self.received == 0 {
            if self.waiting_since.elapsed() > FRAME_PATIENCE {
                self.stop();
                window.set_loading(false);
                toast(&window, "FFmpeg не отдаёт кадры: видео не удаётся декодировать", true);
            } else if self.waiting_since.elapsed() > NOTICED {
                window.set_loading(true);
            }
        }
        Next::Nothing
    }

    /// The frame on the window; in the edit — also as it was and in its colors, for the curtain.
    pub fn show_frame(&mut self, window: &MainWindow) {
        let Some(mut frame) = self.last_frame.clone() else { return };
        if self.editing {
            window.set_before(Image::from_rgba8(frame.clone()));
            if self.grade.0 != self.edit.look {
                self.grade = (self.edit.look, Grade::new(&self.edit.look));
            }
            if let Some(grade) = &self.grade.1 {
                grade.apply(&mut frame);
            }
        }
        if self.settings.blur && (!self.playing || self.shown_frames.is_multiple_of(BACKDROP_EVERY))
            && let Some(fill) = backdrop(&frame)
        {
            window.set_backdrop(fill);
        }
        let picture = Image::from_rgba8(frame);
        if self.editing {
            window.set_after(picture.clone());
            window.set_before_label("Было".into());
            window.set_after_label("Станет".into());
            // Pressed as the file will be, once it rests.
            if !self.playing && self.edit.press.on {
                window.invoke_compare_wanted();
            }
        }
        window.set_frame(picture);
    }

    /// The next piece starts at once when its turn comes: its frames are being read before that.
    fn read_ahead(&mut self, media: Media) {
        let clips = &self.edit.timeline.clips;
        let (Some(clip), Some(tools)) = (clips.get(self.clip), &self.tools) else { return };
        let Some(next) = clips.get(self.clip + 1).filter(|next| next.start != clip.end) else { return };
        if (clip.end as f64 / 1000.0 - self.current) > AHEAD || self.ahead.as_ref().is_some_and(|(start, _)| *start == next.start) {
            return;
        }
        self.ahead = tools.video(&self.path, next.start as f64 / 1000.0, media, false).ok().map(|pipe| (next.start, pipe));
    }

    pub fn show_subtitles(&self, window: &MainWindow) {
        // They are not in the file that is saved.
        let line = if self.subtitles_enabled && !self.editing { self.subtitles.at(self.current) } else { "" };
        if window.get_subtitle_text().as_str() != line {
            window.set_subtitle_text(line.into());
        }
    }

    // ---- The edit ----

    /// Where the player is on the edited track (ms).
    pub fn track_position(&self) -> Option<u64> {
        self.edit.place_of((self.current * 1000.0).round() as u64).map(|(_, at)| at)
    }

    /// The place of the file `by` seconds from here: along the video, or along the edited track.
    pub fn stepped(&self, by: f64) -> f64 {
        if !self.editing {
            return self.current + by;
        }
        let at = self.track_position().unwrap_or(0) as f64 + by * 1000.0;
        self.edit.source_of(at.max(0.0) as u64).map_or(self.current, |source| source as f64 / 1000.0)
    }

    /// The place of the file at `part` (0..1) of the video, or of the edited track.
    pub fn place_at(&self, part: f64) -> f64 {
        if self.editing {
            let at = part.clamp(0.0, 1.0) * self.edit.timeline.duration() as f64;
            self.edit.source_of(at as u64).unwrap_or(0) as f64 / 1000.0
        } else {
            self.media.map_or(0.0, |media| media.duration) * part
        }
    }

    /// The track as it is now; what was removed closes up and then goes.
    pub fn show_edit(&mut self, window: &MainWindow) {
        let scale = window.window().scale_factor();
        self.edit.show(window.get_track_width() * scale, window.get_track_height() * scale, window.get_wave_height() * scale);
        window.set_clip_count(self.edit.timeline.clips.len() as i32);
        window.set_selected_clip(self.edit.selected as i32);
        self.show_look(window);
        compress::show(window, self);
        self.show_changes(window);
        self.show_playhead(window);
    }

    /// What there is to undo, to save, to put back on each page and to compare.
    pub fn show_changes(&self, window: &MainWindow) {
        let look = &self.edit.look;
        window.set_can_undo(self.edit.can_undo());
        window.set_can_redo(self.edit.can_redo());
        window.set_unsaved(self.edit.unsaved());
        let changed = [
            self.edit.timeline.clips.len() > 1 || self.edit.recut(),
            look.filter > 0,
            look.adjust != Default::default(),
            self.edit.press.on,
        ];
        window.set_tabs_changed(ModelRc::new(VecModel::from(changed.to_vec())));
        window.set_comparing(!look.is_neutral() || self.edit.press.on);
    }

    /// The sliders and the filter as they are.
    fn show_look(&self, window: &MainWindow) {
        let look = &self.edit.look;
        let values = color::FIELDS.map(|(field, _)| look.adjust.get(field));
        window.set_look_values(ModelRc::new(VecModel::from(values.to_vec())));
        window.set_look_filter(look.filter as i32);
        window.set_look_strength(look.strength);
    }

    /// Other colors; `done` — the slider is let go.
    pub fn paint(&mut self, change: impl FnOnce(&mut color::Look), done: bool) {
        let Some(window) = self.ui.upgrade() else { return };
        self.edit.paint(change, done);
        self.show_look(&window);
        self.show_changes(&window);
        // While it plays, the next frame comes at once anyway.
        if !self.playing {
            self.show_frame(&window);
        }
    }

    /// The file is pressed another way; `done` — the slider is let go.
    pub fn press(&mut self, change: impl FnOnce(&mut Press), done: bool) {
        let Some(window) = self.ui.upgrade() else { return };
        let was = self.edit.press;
        self.edit.press(change, done);
        compress::show(&window, self);
        self.show_changes(&window);
        if self.playing || self.edit.press == was {
            return;
        }
        if self.edit.press.on {
            // The picture on screen stays until the new one is ready.
            window.invoke_compare_wanted();
        } else {
            self.show_frame(&window);
        }
    }

    /// The file keeps the quality of the original again.
    pub fn reset_press(&mut self) {
        self.edit.unpress();
        self.press(|_| {}, true);
        if let (Some(window), false) = (self.ui.upgrade(), self.playing) {
            self.show_frame(&window);
        }
    }

    /// The list of filters, each on the frame that is on screen.
    pub fn show_samples(&self, window: &MainWindow) {
        if !self.editing || window.get_edit_tab() != FILTERS {
            return;
        }
        let small = self.last_frame.as_ref().and_then(|frame| {
            let size = (SAMPLE_WIDTH, (SAMPLE_WIDTH * frame.height() / frame.width().max(1)).max(1));
            Some(Frame::clone_from_slice(&scaled(frame.as_bytes(), frame.width(), frame.height(), size.0, size.1)?, size.0, size.1))
        });
        let pictures = small.map(|frame| color::samples(&frame)).unwrap_or_default();
        let filters: Vec<FilterView> = PRESETS
            .iter()
            .enumerate()
            .map(|(index, preset)| FilterView {
                name: preset.name.into(),
                picture: pictures.get(index).cloned().map(Image::from_rgba8).unwrap_or_default(),
            })
            .collect();
        window.set_filters(ModelRc::new(VecModel::from(filters)));
    }

    pub fn show_playhead(&self, window: &MainWindow) {
        let total = self.edit.timeline.duration();
        let at = self.track_position();
        window.set_playhead(at.map_or(-1.0, |at| at as f32 / total.max(1) as f32));
        window.set_edit_position(at.unwrap_or(0) as f32 / 1000.0);
        window.set_edit_duration(total as f32 / 1000.0);
    }

    /// The pieces changed: the track shows it, and the missing frames are made.
    pub fn edit_changed(player: &Rc<RefCell<Self>>) {
        {
            let mut state = player.borrow_mut();
            let Some(window) = state.ui.upgrade() else { return };
            // What was read ahead may no longer be next.
            state.ahead.take();
            if let Some((clip, _)) = state.edit.place_of((state.current * 1000.0).round() as u64) {
                state.clip = clip;
            }
            state.show_edit(&window);
            let weak = Rc::downgrade(player);
            state.sweep_timer.start(TimerMode::SingleShot, Duration::from_millis(260), move || {
                if let Some(player) = weak.upgrade() {
                    player.borrow_mut().edit.sweep();
                }
            });
        }
        Self::make_frames(player);
    }

    /// The edit is on screen: the loudness and the frames of the track are made for it, once.
    pub fn start_edit(player: &Rc<RefCell<Self>>) {
        let ask = {
            let mut state = player.borrow_mut();
            let Some(window) = state.ui.upgrade() else { return };
            state.show_edit(&window);
            state.media.filter(|media| media.audio && !state.edit.has_loudness()).zip(state.tools.clone())
        };
        if let Some((media, tools)) = ask {
            let (path, generation) = {
                let state = player.borrow();
                (state.path.clone(), state.generation)
            };
            let count = ((media.duration * 50.0) as usize).clamp(300, 20_000);
            let weak = Rc::downgrade(player);
            task::run(
                move || tools.loudness(&path, media.duration, count),
                move |loudness| {
                    let (Some(Ok(loudness)), Some(player)) = (loudness, weak.upgrade()) else { return };
                    let mut state = player.borrow_mut();
                    if state.generation == generation {
                        state.edit.set_loudness(loudness);
                        if let Some(window) = state.ui.upgrade() {
                            state.show_edit(&window);
                        }
                    }
                },
            );
        }
        Self::make_frames(player);
    }

    /// Makes the frames the track lacks, a few at a time.
    pub fn make_frames(player: &Rc<RefCell<Self>>) {
        loop {
            let (tools, path, media, moment, size, generation) = {
                let mut state = player.borrow_mut();
                let (Some(media), Some(tools)) = (state.media, state.tools.clone()) else { return };
                if state.frames_busy >= FRAME_MAKERS || !state.editing {
                    return;
                }
                let Some((moment, size)) = state.edit.wanted_frame() else { return };
                state.frames_busy += 1;
                (tools, state.path.clone(), media, moment, size, state.generation)
            };
            let weak = Rc::downgrade(player);
            task::run(
                move || track_frame(&tools, &path, media, moment, size),
                move |frame| {
                    let Some(player) = weak.upgrade() else { return };
                    {
                        let mut state = player.borrow_mut();
                        if state.generation != generation {
                            return;
                        }
                        state.frames_busy -= 1;
                        if let Some(Some(frame)) = frame
                            && state.edit.set_frame(moment, frame)
                            && let Some(window) = state.ui.upgrade()
                        {
                            state.show_edit(&window);
                        }
                    }
                    Self::make_frames(&player);
                },
            );
        }
    }

    // ---- The file itself ----

    /// Stops everything that reads the file, does `work` with it in a thread, and goes on from the same place:
    /// `done` gets the answer and says whether to.
    pub fn with_file_free<T: Send + 'static>(
        player: &Rc<RefCell<Self>>,
        work: impl FnOnce(&Path) -> T + Send + 'static,
        done: impl FnOnce(&Rc<RefCell<Self>>, T) -> bool + 'static,
    ) {
        let (path, position, playing, generation) = {
            let mut state = player.borrow_mut();
            let kept = (state.path.clone(), state.current, state.playing);
            state.stop();
            // The pictures of the seek bar are made again if they weren't finished.
            state.thumbs_generation.store(u64::MAX, Ordering::Relaxed);
            state.thumbs_timer.stop();
            state.thumbs_from = None;
            state.lengths_from = None;
            (kept.0, kept.1, kept.2, state.generation)
        };
        let weak = Rc::downgrade(player);
        task::run(
            move || work(&path),
            move |answer| {
                let (Some(answer), Some(player)) = (answer, weak.upgrade()) else { return };
                let same = player.borrow().generation == generation;
                if done(&player, answer) && same {
                    {
                        let mut state = player.borrow_mut();
                        state.thumbs_generation.store(generation, Ordering::Relaxed);
                        if state.thumbs.iter().any(Option::is_none) {
                            state.thumbs = Vec::new();
                        }
                    }
                    Self::play_at(&player, position, playing);
                    Self::start_thumbs(&player);
                }
            },
        );
    }

    /// The name of the new file the edit will be saved to.
    pub fn name_new_file(&mut self, stem: &str) {
        let Some(window) = self.ui.upgrade() else { return };
        match silentium::files::checked_name(stem) {
            Ok(name) => {
                // Left as the video is called, it is no new name.
                self.edit.name = if name == self.stem() { String::new() } else { name };
                window.set_new_name(self.edit.name.as_str().into());
                window.set_renaming(false);
                window.set_unsaved(self.edit.unsaved());
            }
            Err(reason) => toast(&window, reason, true),
        }
    }
}

/// Tries again for a while: a program that read the file a moment ago may not have let it go yet.
pub fn when_free<T>(mut work: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let started = Instant::now();
    loop {
        match work() {
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32 | 33)) && started.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(60));
            }
            answer => return answer,
        }
    }
}

/// What a thread has sent so far, and whether it has finished.
fn drain<T>(from: Option<&Receiver<T>>) -> (Vec<T>, bool) {
    let mut items = Vec::new();
    let Some(from) = from else { return (items, true) };
    loop {
        match from.try_recv() {
            Ok(item) => items.push(item),
            Err(TryRecvError::Empty) => return (items, false),
            Err(TryRecvError::Disconnected) => return (items, true),
        }
    }
}

/// What the window keeps while its edge is dragged.
pub fn shape(window: &MainWindow, media: Media) -> aspect::Shape {
    let scale = f64::from(window.window().scale_factor());
    let theme = window.global::<Theme>();
    let margin = if theme.get_own_corners() { f64::from(theme.get_shadow_margin()) } else { 0.0 };
    aspect::Shape {
        ratio: f64::from(media.width) / f64::from(media.height),
        margin: margin * scale,
        least: (LEAST_WINDOW.0 * scale, LEAST_WINDOW.1 * scale),
    }
}

/// As `min-width` and `min-height` of the window.
const LEAST_WINDOW: (f64, f64) = (480.0, 320.0);

/// The window takes the proportions of the video and a size to look at it (`aspect::first_size`). Its middle stays where
/// it was, as far as the screen lets it. `keep_height`: only the width changes.
/// Returns false when the window fills the screen and can't.
fn fit_window(window: &MainWindow, media: Media, keep_height: bool) -> bool {
    if window.window().is_maximized() || window.window().is_fullscreen() {
        return false;
    }
    let shape = shape(window, media);
    if keep_height {
        keep_the_height(window, &shape);
        return true;
    }
    let area = silentium::window::hwnd(window.window()).and_then(aspect::work_area);
    let place = window.window().with_winit_window(|native| {
        let area = area?;
        let (left, top) = (f64::from(area.left), f64::from(area.top));
        let (room_w, room_h) = (f64::from(area.right) - left, f64::from(area.bottom) - top);
        let edges = shape.margin * 2.0;
        let inside = |size: (f64, f64)| (size.0 - edges, size.1 - edges);
        let (w, h) = aspect::first_size((f64::from(media.width), f64::from(media.height)), inside((room_w, room_h)), inside(shape.least));
        let (w, h) = (w + edges, h + edges);
        let outer = native.outer_position().ok()?;
        let size = native.outer_size();
        let center = (f64::from(outer.x) + f64::from(size.width) / 2.0, f64::from(outer.y) + f64::from(size.height) / 2.0);
        let x = (center.0 - w / 2.0).clamp(left, left + (room_w - w).max(0.0));
        let y = (center.1 - h / 2.0).clamp(top, top + (room_h - h).max(0.0));
        Some((x, y, w, h))
    });
    if let Some(Some((x, y, w, h))) = place {
        window.window().set_size(slint::PhysicalSize::new(w.round() as u32, h.round() as u32));
        window.window().set_position(slint::PhysicalPosition::new(x.round() as i32, y.round() as i32));
    }
    true
}

/// The width of the window follows the video, its height and its middle stay; one step, so nothing flickers.
fn keep_the_height(window: &MainWindow, shape: &aspect::Shape) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos};
    let Some(hwnd) = silentium::window::hwnd(window.window()) else { return };
    let mut now = RECT::default();
    // SAFETY: the window is this program's own, `now` is writable.
    if unsafe { GetWindowRect(hwnd, &mut now) }.is_err() {
        return;
    }
    let area = aspect::work_area(hwnd).unwrap_or(now);
    let (height, room) = (f64::from(now.bottom - now.top), f64::from(area.right - area.left));
    let width = ((height - shape.margin * 2.0) * shape.ratio + shape.margin * 2.0).max(shape.least.0).min(room).round() as i32;
    let left = ((now.left + now.right - width) / 2).clamp(area.left, (area.right - width).max(area.left));
    // SAFETY: as above.
    let _ = unsafe { SetWindowPos(hwnd, None, left, now.top, width, now.bottom - now.top, SWP_NOZORDER | SWP_NOACTIVATE) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_blurred_fill_keeps_the_proportions() {
        let frame = SharedPixelBuffer::<Rgba8Pixel>::new(640, 360);
        assert!(backdrop(&frame).is_some());
        let pixels = scaled(frame.as_bytes(), 640, 360, 24, 13).unwrap();
        assert_eq!(pixels.len(), 24 * 13 * 4);
    }
}
