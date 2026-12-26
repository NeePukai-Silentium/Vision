#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../core/src/app_theme.rs"]
mod app_theme;
mod aspect;
mod color;
mod compress;
#[cfg(feature = "dev")]
#[path = "../core/src/headless.rs"]
mod headless;
/// Only the parts of the shared editor that video needs: the clips and the colors of the quick edit and the frame size
/// presets.
mod editor {
    #[path = "../../core/editor/src/adjust.rs"]
    pub mod adjust;
    #[path = "../../core/editor/src/doc.rs"]
    #[allow(dead_code)]
    pub mod doc;
    #[path = "../../core/editor/src/presets.rs"]
    pub mod presets;
    #[path = "../../core/editor/src/output.rs"]
    #[allow(dead_code)]
    pub mod output;
    #[path = "../../core/editor/src/timeline.rs"]
    #[allow(dead_code)]
    pub mod timeline;
}
mod edit;
mod folder;
mod leave;
mod menu;
mod player;
mod recent;
#[path = "../core/src/recycle.rs"]
mod recycle;
mod resume;
mod save;
mod shell_picture;
mod sound;
#[path = "../core/src/mod.rs"]
mod silentium;
#[path = "../core/text/src/encoding.rs"]
#[allow(dead_code)]
mod subtitle_encoding;
mod subtitles;
mod task;
mod thumbs;
#[path = "../core/src/update.rs"]
mod update;
#[path = "../core/video/src/mod.rs"]
mod video;

use std::cell::RefCell;
#[cfg(feature = "dev")]
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use folder::file_name;
use leave::{Leave, leave};
use player::{Awaited, Opening, Player, backdrop};
use serde::{Deserialize, Serialize};
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::event::WindowEvent;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use video::Tools;

slint::include_modules!();

const APP_NAME: &str = "Vision";

thread_local! {
    static TOAST: Timer = Timer::default();
}

/// A message over the bottom of the window; it goes away by itself (`long`: errors, read for longer).
fn toast(window: &MainWindow, text: impl Into<SharedString>, long: bool) {
    window.set_toast(text.into());
    window.set_toast_shown(true);
    let weak = window.as_weak();
    TOAST.with(|timer| {
        timer.start(TimerMode::SingleShot, Duration::from_secs(if long { 7 } else { 4 }), move || {
            if let Some(window) = weak.upgrade() {
                window.set_toast_shown(false);
            }
        });
    });
}

/// «1:05», «1:02:03».
fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    let (hours, minutes, rest) = (whole / 3600, whole / 60 % 60, whole % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{rest:02}") } else { format!("{minutes}:{rest:02}") }
}

/// What the user set in Vision: kept in `%LOCALAPPDATA%\Silentium\Vision\settings.json`.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    step: f32,
    long_step: f32,
    resume: bool,
    volume: f32,
    gain: u32,
    /// Pictures of the place under the mouse over the seek bar.
    thumbs: bool,
    /// The blurred frame at the sides of a video that does not fill the window.
    blur: bool,
    /// The list of the folder: 0 — at the right edge, 1 — by its button.
    list_mode: i32,
    /// The next video of the folder starts by itself when one ends.
    #[serde(alias = "autoplay_always")]
    autoplay: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { step: 5.0, long_step: 30.0, resume: true, volume: 100.0, gain: 100, thumbs: true, blur: true, list_mode: 0, autoplay: false }
    }
}

impl Settings {
    fn file() -> Option<PathBuf> {
        Some(silentium::apps::data_folder(APP_NAME)?.join("settings.json"))
    }

    fn load() -> Self {
        Self::file().and_then(|file| std::fs::read(file).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    fn save(&self) {
        if let (Some(file), Ok(text)) = (Self::file(), serde_json::to_vec_pretty(self)) {
            let _ = silentium::files::keep(&file, &text);
        }
    }
}

/// The start page's list of videos opened lately: the words at once, the pictures (and which videos are gone) as they
/// are read in a thread.
fn show_recent(window: &MainWindow, player: &Rc<RefCell<Player>>) {
    let state = player.borrow();
    let entries = state.recent.entries().to_vec();
    let rows: Vec<RecentVideo> = entries
        .iter()
        .map(|entry| RecentVideo {
            name: file_name(&entry.path).into(),
            folder: entry.path.parent().map(|folder| folder.display().to_string()).unwrap_or_default().into(),
            duration: clock(entry.duration).into(),
            date: recent::date_text(entry.opened).into(),
            progress: state.resume.progress(&entry.path).map_or(-1.0, |p| p as f32),
            has_thumb: false,
            thumb: Image::default(),
        })
        .collect();
    drop(state);
    let model = Rc::new(VecModel::from(rows));
    window.set_recent(ModelRc::from(model.clone()));
    let paths: Vec<PathBuf> = entries.into_iter().map(|entry| entry.path).collect();
    let read = paths.clone();
    task::run(
        move || read.iter().map(|path| recent::saved_thumb(path)).collect::<Vec<_>>(),
        {
            let model = model.clone();
            move |pictures| {
                for (index, picture) in pictures.into_iter().flatten().enumerate() {
                    if let (Some(picture), Some(mut row)) = (picture, model.row_data(index)) {
                        row.thumb = Image::from_rgba8(picture);
                        row.has_thumb = true;
                        model.set_row_data(index, row);
                    }
                }
            }
        },
    );
    let (weak, owner) = (window.as_weak(), Rc::downgrade(player));
    task::run(
        move || paths.into_iter().filter(|path| !path.is_file()).collect::<Vec<_>>(),
        move |gone| {
            let (Some(gone), Some(window), Some(player)) = (gone, weak.upgrade(), owner.upgrade()) else { return };
            if gone.is_empty() {
                return;
            }
            let kept: Vec<RecentVideo> = {
                let mut player = player.borrow_mut();
                let kept = player.recent.entries().iter().zip(model.iter()).filter(|(entry, _)| !gone.contains(&entry.path)).map(|(_, row)| row).collect();
                player.recent.forget(&gone);
                kept
            };
            // A video opened meanwhile has the page to itself.
            if !window.get_opened() {
                window.set_recent(ModelRc::new(VecModel::from(kept)));
            }
        },
    );
}

fn places_text() -> String {
    Tools::places().iter().map(|place| place.display().to_string()).collect::<Vec<_>>().join("\n")
}

#[cfg(feature = "dev")]
fn selftest(path: &Path) -> std::io::Result<()> {
    let tools = Tools::discover().ok_or_else(|| std::io::Error::other("FFmpeg не найден"))?;
    let media = tools.probe(path)?;
    for index in 0..10 {
        let pipe = tools.video(path, media.duration * f64::from(index) / 10.0, media, true)?;
        let frame = pipe.frames.recv_timeout(Duration::from_secs(30)).map_err(std::io::Error::other)?;
        assert_eq!(frame.len(), pipe.width as usize * pipe.height as usize * 4);
    }
    let temp = std::env::temp_dir().join(format!("vision-selftest-{}", std::process::id()));
    std::fs::create_dir(&temp)?;
    let target = temp.join("clip.gif");
    let span = (media.duration * 1000.0).min(1000.0) as u64;
    let result = tools.export(path, &target, &[(0, span)], video::Export::Gif, media.audio, 2_000).and_then(|()| tools.probe(&target)).map(drop);
    std::fs::remove_dir_all(temp)?;
    result
}

/// The seek bar is dragged, or a line of the edit: a frame at most every 90 ms, then on from where it is let go.
fn scrub(owner: &Rc<RefCell<Player>>, value: f64, done: bool) {
    let mut state = owner.borrow_mut();
    if state.media.is_none() {
        return;
    }
    if state.scrub_resume.is_none() {
        state.scrub_resume = Some(state.playing);
        if state.playing {
            state.stop();
        }
    }
    if done {
        let resume = state.scrub_resume.take().unwrap_or(false);
        state.seek_timer.stop();
        drop(state);
        Player::play_at(owner, value, resume);
        return;
    }
    state.pending_seek = value;
    if state.editing {
        // The line follows the mouse at once, the frame comes after it.
        state.current = value;
        if let Some(window) = state.ui.upgrade() {
            state.show_playhead(&window);
        }
    }
    if !state.seek_timer.running() {
        let player = Rc::downgrade(owner);
        state.seek_timer.start(TimerMode::SingleShot, Duration::from_millis(90), move || {
            if let Some(player) = player.upgrade() {
                let at = player.borrow().pending_seek;
                Player::play_at(&player, at, false);
            }
        });
    }
}

/// Opens the edit, or closes it.
fn toggle_editor(owner: &Rc<RefCell<Player>>) {
    let (editing, again) = {
        let mut player = owner.borrow_mut();
        let Some(window) = player.ui.upgrade() else { return };
        if player.media.is_none() {
            return;
        }
        let before = (player.pace(), player.gain());
        player.editing = !player.editing;
        window.set_menu_open(false);
        window.set_renaming(false);
        window.set_editing(player.editing);
        player.show_subtitles(&window);
        if !player.playing {
            player.show_frame(&window);
        }
        // The edit has no speed or gain of its own: what plays goes on at the right ones.
        let again = (player.playing && before != (player.pace(), player.gain())).then_some(player.current);
        (player.editing, again)
    };
    if let Some(at) = again {
        Player::play_at(owner, at, true);
    }
    if editing {
        Player::start_edit(owner);
        edited(owner, true);
    }
}

/// Undo and redo: the pieces slide only when one was put in or taken out, not when they were cut apart or joined.
fn step_back(owner: &Rc<RefCell<Player>>, step: impl FnOnce(&mut edit::Edit) -> bool) {
    let (done, same) = {
        let mut player = owner.borrow_mut();
        let before = player.edit.parts();
        let done = step(&mut player.edit);
        (done, player.edit.parts() == before)
    };
    if done {
        edited(owner, same);
    }
}

/// After a change of the edit: the track and the frame show it, and the player leaves a place that is no longer there.
/// `still`: the pieces are at their places at once, without a slide.
fn edited(owner: &Rc<RefCell<Player>>, still: bool) {
    {
        let mut player = owner.borrow_mut();
        if let Some(window) = player.ui.upgrade() {
            window.set_track_still(still);
            if !player.playing {
                player.show_frame(&window);
            }
        }
    }
    Player::edit_changed(owner);
    let moved = {
        let player = owner.borrow();
        let next = player.edit.timeline.clips.get(player.edit.selected).map(|clip| clip.start as f64 / 1000.0);
        next.filter(|_| player.track_position().is_none()).map(|at| (at, player.playing))
    };
    if let Some((at, playing)) = moved {
        Player::play_at(owner, at, playing);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Puts the app in Programs\Silentium (a download, `--install-dev`) or removes it (`--uninstall-self`).
    silentium::install_self::on_start(include_str!("../silentium.toml"));
    let mut args = std::env::args_os().skip(1);
    let mut file = args.next();
    #[cfg(feature = "dev")]
    if file.as_deref().is_some_and(|arg| arg == "--selftest") {
        let path = args.next().ok_or("--selftest <видео>")?;
        selftest(Path::new(&path))?;
        return Ok(());
    }
    let editing = file.as_deref().is_some_and(|arg| arg == "--edit");
    if editing {
        file = args.next();
    }
    #[cfg(feature = "dev")]
    let mut snapshot = headless::from_env();
    #[cfg(not(feature = "dev"))]
    let snapshot: Option<()> = None;
    let window = MainWindow::new()?;
    let _look = app_theme::AppTheme::install(&window, APP_NAME, None, None);
    let settings = Settings::load();
    window.set_step(settings.step);
    window.set_long_step(settings.long_step);
    window.set_resume_enabled(settings.resume);
    window.set_volume(settings.volume);
    window.set_seek_thumbs(settings.thumbs);
    window.set_blur_fill(settings.blur);
    window.set_list_mode(settings.list_mode);
    window.set_autoplay(settings.autoplay);
    window.set_look_names(ModelRc::new(VecModel::from(color::FIELDS.map(|(_, name)| name.into()).to_vec())));
    let tools = Tools::discover();
    match tools.clone() {
        Some(tools) => {
            std::thread::spawn(move || tools.warm_up());
        }
        None => window.set_tools_missing(places_text().into()),
    }
    let player = Rc::new(RefCell::new(Player::new(&window, tools, settings, recent::Recent::load(), snapshot.is_none())));
    let weak = window.as_weak();
    task::run(
        || silentium::apps::provides("video.edit").is_some(),
        move |available| {
            if let Some(window) = weak.upgrade() {
                window.set_cinematics_available(available.unwrap_or(false));
            }
        },
    );

    // Files dragged onto the window; where the mouse is; the scale of the screen.
    let weak = window.as_weak();
    let dropped = player.clone();
    let mut shaped = false;
    let keeper = silentium::window::Keeper::install(window.window(), APP_NAME, move |event: &WindowEvent| {
        let Some(window) = weak.upgrade() else { return };
        if !std::mem::replace(&mut shaped, true) {
            let (weak, player) = (window.as_weak(), dropped.clone());
            aspect::install(window.window(), move || {
                let window = weak.upgrade().filter(|window| window.get_opened() && !window.get_settings_shown())?;
                Some(player::shape(&window, player.try_borrow().ok()?.media?))
            });
        }
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let at = position.to_logical::<f32>(f64::from(window.window().scale_factor()));
                window.global::<Pointer>().set_x(at.x);
                window.global::<Pointer>().set_y(at.y);
            }
            WindowEvent::CursorLeft { .. } => window.global::<Pointer>().set_x(-1000.0),
            WindowEvent::HoveredFile(_) => window.set_drop_hover(true),
            WindowEvent::HoveredFileCancelled => window.set_drop_hover(false),
            WindowEvent::DroppedFile(path) => {
                window.set_drop_hover(false);
                let (player, path) = (dropped.clone(), path.clone());
                Timer::single_shot(Duration::ZERO, move || leave(&player, Leave::Open(path, Opening::Chosen)));
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => window.global::<Theme>().set_scale_factor(*scale_factor as f32),
            _ => {}
        }
    });

    let weak = window.as_weak();
    window.on_minimize_window(move || {
        if let Some(window) = weak.upgrade() {
            window.window().set_minimized(true);
        }
    });
    let weak = window.as_weak();
    window.on_drag_window(move || {
        if let Some(window) = weak.upgrade() {
            window.window().with_winit_window(|native| native.drag_window());
        }
    });
    let owner = player.clone();
    window.on_select_file(move || {
        let Some(window) = owner.borrow().ui.upgrade() else { return };
        match silentium::file_dialog::open(window.window()) {
            Ok(Some(path)) => leave(&owner, Leave::Open(path, Opening::Chosen)),
            Ok(None) => {}
            Err(error) => toast(&window, format!("Не удалось открыть окно выбора: {error}"), true),
        }
    });
    let owner = player.clone();
    window.on_toggle_play(move || {
        let (position, playing) = {
            let player = owner.borrow();
            let Some(media) = player.media else { return };
            // At the end it starts over; a place that was cut out gives way to the start of the edit.
            let start = player.place_at(0.0);
            let left = if player.editing {
                player.track_position().map_or(0.0, |at| player.edit.timeline.duration().saturating_sub(at) as f64 / 1000.0)
            } else {
                media.duration - player.current
            };
            (if left <= 0.25 { start } else { player.current }, player.playing)
        };
        if playing {
            let mut player = owner.borrow_mut();
            player.stop();
            player.note_position();
            // In the edit a frame at rest is shown as the file will have it.
            if let Some(window) = player.ui.upgrade().filter(|_| player.editing) {
                player.show_frame(&window);
                player.show_samples(&window);
            }
        } else {
            Player::play_at(&owner, position, true);
        }
    });
    let owner = player.clone();
    window.on_seek(move |value, done| scrub(&owner, f64::from(value), done));
    let owner = player.clone();
    window.on_edit_seek(move |part, done| {
        let at = owner.borrow().place_at(f64::from(part));
        scrub(&owner, at, done);
    });
    let owner = player.clone();
    window.on_jump(move |step| {
        let (position, playing) = {
            let player = owner.borrow();
            (player.stepped(f64::from(step)), player.playing)
        };
        Player::play_at(&owner, position, playing);
    });
    let owner = player.clone();
    window.on_frame_step(move |step| {
        let position = {
            let mut player = owner.borrow_mut();
            let Some(media) = player.media else { return };
            player.stop();
            player.stepped(f64::from(step) / Tools::frame_rate(media))
        };
        Player::play_at(&owner, position, false);
    });
    let owner = player.clone();
    window.on_go_to(move |fraction| {
        let (position, playing) = {
            let player = owner.borrow();
            (player.place_at(f64::from(fraction)), player.playing)
        };
        Player::play_at(&owner, position, playing);
    });
    let owner = player.clone();
    window.on_volume_changed(move |value| {
        let mut player = owner.borrow_mut();
        player.settings.volume = value.round().clamp(0.0, 100.0);
        if player.muted && value > 0.0 {
            player.muted = false;
            if let Some(window) = player.ui.upgrade() {
                window.set_muted(false);
            }
        }
        player.show_volume();
    });
    let owner = player.clone();
    window.on_mute(move || {
        let mut player = owner.borrow_mut();
        player.muted = !player.muted;
        if let Some(window) = player.ui.upgrade() {
            window.set_muted(player.muted);
        }
        player.show_volume();
    });
    let owner = player.clone();
    window.on_toggle_subtitles(move || {
        let mut player = owner.borrow_mut();
        let Some(window) = player.ui.upgrade() else { return };
        if player.editing {
            return;
        }
        if player.subtitles.is_empty() {
            toast(&window, "Субтитров рядом с видео нет. Файл можно выбрать в меню плеера", false);
            return;
        }
        player.subtitles_enabled = !player.subtitles_enabled;
        player.show_subtitles(&window);
        toast(&window, if player.subtitles_enabled { "Субтитры включены" } else { "Субтитры выключены" }, false);
    });
    let owner = player.clone();
    window.on_speed_step(move |delta| {
        let (position, playing) = {
            let mut player = owner.borrow_mut();
            if player.media.is_none() || player.editing {
                return;
            }
            player.speed = (player.speed + f64::from(delta)).clamp(0.25, 2.0);
            if let Some(window) = player.ui.upgrade() {
                toast(&window, format!("Скорость {}", menu::speed_text(player.speed)), false);
            }
            (player.current, player.playing)
        };
        Player::play_at(&owner, position, playing);
    });
    let owner = player.clone();
    window.on_neighbor(move |step| {
        let next = owner.borrow().neighbor(step);
        match next {
            Some(path) => leave(&owner, Leave::Open(path, Opening::Paged)),
            None => {
                if let Some(window) = owner.borrow().ui.upgrade() {
                    toast(&window, if step < 0 { "Это первое видео в папке" } else { "Это последнее видео в папке" }, false);
                }
            }
        }
    });
    let owner = player.clone();
    window.on_from_start(move || {
        owner.borrow().hide_resume();
        let playing = owner.borrow().playing;
        Player::play_at(&owner, 0.0, playing);
    });
    let owner = player.clone();
    window.on_rewind(move || {
        owner.borrow().hide_resume();
        Player::rewind(&owner);
    });
    let owner = player.clone();
    window.on_rewind_back(move || Player::rewind_back(&owner));
    let owner = player.clone();
    window.on_name_typed(move |name| owner.borrow_mut().name_new_file(&name));
    let owner = player.clone();
    window.on_name_wanted(move || {
        let player = owner.borrow();
        if player.edit.name.is_empty() { player.stem().into() } else { player.edit.name.as_str().into() }
    });
    let owner = player.clone();
    window.on_go_home(move || leave(&owner, Leave::Home));
    let owner = player.clone();
    window.on_close_window(move || leave(&owner, Leave::Close));
    let owner = player.clone();
    window.window().on_close_requested(move || {
        // It hides the window itself, now or after the answer.
        leave(&owner, Leave::Close);
        slint::CloseRequestResponse::KeepWindowShown
    });
    let owner = player.clone();
    window.on_leave_answered(move |answer| leave::answer(&owner, answer));
    let owner = player.clone();
    window.on_window_restored(move || {
        // Windows gives the window its old place a moment later.
        let owner = owner.clone();
        Timer::single_shot(Duration::from_millis(60), move || owner.borrow_mut().window_restored());
    });

    // ---- FFmpeg, when no app has brought it yet ----
    let owner = player.clone();
    window.on_fetch_tools(move || {
        let Some(window) = owner.borrow().ui.upgrade() else { return };
        if window.get_tools_progress() >= 0.0 {
            return;
        }
        window.set_tools_missing(places_text().into());
        window.set_tools_progress(0.0);
        let (bar, owner) = (window.as_weak(), owner.clone());
        task::run(
            move || {
                update::install_component("ffmpeg", &|part| {
                    let _ = bar.upgrade_in_event_loop(move |window| window.set_tools_progress(part));
                })
            },
            move |done| {
                window.set_tools_progress(-1.0);
                match done {
                    Some(Ok(())) => {
                        let tools = Tools::discover();
                        if tools.is_some() {
                            window.set_tools_missing(Default::default());
                        }
                        let awaited = {
                            let mut player = owner.borrow_mut();
                            player.tools = tools;
                            player.awaited.take()
                        };
                        match awaited {
                            Some(Awaited::Open(path, editing, opening)) => Player::open(&owner, path, editing, opening),
                            _ if !window.get_opened() => {}
                            Some(Awaited::Place(position, playing)) => {
                                toast(&window, "FFmpeg снова на месте", false);
                                Player::play_at(&owner, position, playing);
                            }
                            None => toast(&window, "FFmpeg снова на месте", false),
                        }
                    }
                    Some(Err(error)) => toast(&window, format!("Не удалось скачать FFmpeg: {error}"), true),
                    None => toast(&window, "Не удалось скачать FFmpeg", true),
                }
            },
        );
    });

    // ---- Settings ----
    let owner = player.clone();
    window.on_settings_changed(move || {
        let mut player = owner.borrow_mut();
        let Some(window) = player.ui.upgrade() else { return };
        player.settings.step = window.get_step().round().clamp(1.0, 30.0);
        player.settings.long_step = window.get_long_step().round().clamp(1.0, 300.0);
        player.settings.resume = window.get_resume_enabled();
        player.settings.autoplay = window.get_autoplay();
        player.settings.list_mode = window.get_list_mode().clamp(0, 1);
        let blur = window.get_blur_fill();
        if blur && !player.settings.blur {
            if let Some(fill) = player.last_frame.as_ref().and_then(backdrop) {
                window.set_backdrop(fill);
            }
        } else if !blur {
            window.set_backdrop(Image::default());
        }
        player.settings.blur = blur;
        player.settings.thumbs = window.get_seek_thumbs();
        window.set_step(player.settings.step);
        window.set_long_step(player.settings.long_step);
        player.settings.save();
        drop(player);
        Player::start_thumbs(&owner);
    });

    // ---- The folder and the start page ----
    let owner = player.clone();
    window.on_seek_hovered(move |time| {
        let player = owner.borrow();
        if let Some(window) = player.ui.upgrade() {
            player.preview_at(&window, f64::from(time));
        }
    });
    let owner = player.clone();
    window.on_open_recent(move |index| {
        let path = owner.borrow().recent.entries().get(index as usize).map(|entry| entry.path.clone());
        if let Some(path) = path {
            Player::open(&owner, path, false, Opening::Chosen);
        }
    });
    let owner = player.clone();
    window.on_folder_picked(move |index| {
        let path = owner.borrow().files.get(index as usize).cloned();
        if let Some(path) = path
            && path != owner.borrow().path
        {
            leave(&owner, Leave::Open(path, Opening::Paged));
        }
    });
    let owner = player.clone();
    window.on_folder_shown(move || Player::read_lengths(&owner));

    // ---- The edit ----
    let owner = player.clone();
    window.on_toggle_editor(move || toggle_editor(&owner));
    let owner = player.clone();
    window.on_tab_opened(move || {
        let player = owner.borrow();
        if let Some(window) = player.ui.upgrade() {
            player.show_samples(&window);
        }
    });
    let owner = player.clone();
    window.on_tab_reset(move |tab| match tab {
        0 => {
            let done = owner.borrow_mut().edit.uncut();
            if done {
                edited(&owner, false);
            }
        }
        1 => owner.borrow_mut().paint(|look| (look.filter, look.strength) = (0, 1.0), true),
        2 => owner.borrow_mut().paint(|look| look.adjust = Default::default(), true),
        _ => {
            if let Some(window) = owner.borrow().ui.upgrade() {
                window.set_custom_frame(false);
            }
            owner.borrow_mut().reset_press();
        }
    });
    window.on_export_cancel(save::cancel);
    let owner = player.clone();
    let frames_timer = Timer::default();
    window.on_track_resized(move || {
        // It may come in the middle of another change of the window.
        if let Ok(mut player) = owner.try_borrow_mut()
            && player.editing
            && let Some(window) = player.ui.upgrade()
        {
            player.show_edit(&window);
            // Another width shows other frames: they are made once the window rests.
            let owner = owner.clone();
            frames_timer.start(TimerMode::SingleShot, Duration::from_millis(300), move || Player::make_frames(&owner));
        }
    });
    let owner = player.clone();
    window.on_split(move || {
        let done = {
            let mut player = owner.borrow_mut();
            player.track_position().is_some_and(|at| player.edit.split(at))
        };
        if done {
            edited(&owner, true);
        }
    });
    let owner = player.clone();
    window.on_remove_clip(move || {
        let done = owner.borrow_mut().edit.remove();
        if done {
            edited(&owner, false);
        }
    });
    let owner = player.clone();
    window.on_undo(move || {
        step_back(&owner, edit::Edit::undo);
    });
    let owner = player.clone();
    window.on_redo(move || {
        step_back(&owner, edit::Edit::redo);
    });

    // ---- The colors of the edit ----
    let owner = player.clone();
    window.on_look_slid(move |index, value, done| {
        let Some(&(field, _)) = color::FIELDS.get(index as usize) else { return };
        // Close to the middle is the middle: it is hard to hit by hand.
        let value = if value.abs() < 0.03 { 0.0 } else { value };
        owner.borrow_mut().paint(|look| look.adjust.set(field, value), done);
    });
    let owner = player.clone();
    window.on_filter_picked(move |index| {
        owner.borrow_mut().paint(|look| (look.filter, look.strength) = (index.max(0) as usize, 1.0), true);
    });
    let owner = player.clone();
    window.on_strength_slid(move |value, done| owner.borrow_mut().paint(|look| look.strength = value.clamp(0.0, 1.0), done));
    let owner = player.clone();
    window.on_clip_dragged(move |row, middle| owner.borrow_mut().edit.drag(row as usize, f64::from(middle)));
    let owner = player.clone();
    window.on_clip_dropped(move |row| {
        owner.borrow_mut().edit.drop(row as usize);
        edited(&owner, false);
    });
    let owner = player.clone();
    window.on_clip_picked(move |row, fraction| {
        let (at, playing) = {
            let mut player = owner.borrow_mut();
            let Some(index) = player.edit.clip_of_row(row as usize) else { return };
            let clip = player.edit.timeline.clips[index];
            player.edit.selected = index;
            if let Some(window) = player.ui.upgrade() {
                window.set_selected_clip(index as i32);
            }
            let into = clip.duration() as f64 * f64::from(fraction.clamp(0.0, 1.0));
            ((clip.start as f64 + into).min(clip.end as f64 - 1.0) / 1000.0, player.playing)
        };
        Player::play_at(&owner, at, playing);
    });
    let owner = player.clone();
    window.on_overwrite(move || {
        save::overwrite(&owner);
    });

    let compressor = compress::Compressor::new(&window, player.clone());
    menu::Menu::install(&window, player.clone(), compressor);
    match file {
        Some(path) => Player::open(&player, std::path::absolute(&path).unwrap_or_else(|_| PathBuf::from(&path)), editing, Opening::Started),
        None => show_recent(&window, &player),
    }
    if player.borrow().tools.is_none() {
        window.invoke_fetch_tools();
    }
    let owner = player.clone();
    update::watch(&window, include_str!("../silentium.toml"), "Vision", move |window, asked| {
        let (watching, unsaved) = {
            let player = owner.borrow();
            (window.get_opened().then(|| player.path.clone()), player.edit.unsaved())
        };
        if unsaved || window.get_exporting() {
            if asked {
                toast(window, "Сначала сохраните видео", false);
            }
            return None;
        }
        // A video on the screen isn't taken away without a word.
        if watching.is_some() && !asked {
            return None;
        }
        let _ = window.hide();
        Some(watching.map(PathBuf::into_os_string).into_iter().collect())
    });
    #[cfg(feature = "dev")]
    if let Some((view, out)) = &mut snapshot {
        let weak = window.as_weak();
        view.on_move(move |at| {
            if let Some(window) = weak.upgrade() {
                window.global::<Pointer>().set_x(at.x);
                window.global::<Pointer>().set_y(at.y);
            }
        });
        window.show()?;
        view.play(out)?;
        player.borrow_mut().close();
        save::stop();
        return Ok(());
    }
    window.run()?;
    player.borrow_mut().close();
    save::stop();
    keeper.save(window.window());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_drops_hours_when_there_are_none() {
        assert_eq!(clock(65.4), "1:05");
        assert_eq!(clock(3723.0), "1:02:03");
    }
}
