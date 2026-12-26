//! The lists over the player: ⋯, «Сохранить» of the edit, the frame size of its compression.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::compress::Compressor;
use crate::folder::file_name;
use crate::player::Player;
use crate::video::Export;
use crate::{Icons, InfoLine, MainWindow, MenuEntry, MenuKind, save, silentium, subtitles, toast};

const SPEEDS: [f64; 8] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
const GAINS: [u32; 5] = [100, 125, 150, 175, 200];

/// What a row does.
#[derive(Clone, Copy, PartialEq)]
enum Action {
    None,
    Speed,
    Subtitles,
    Sound,
    Repeat,
    Snapshot,
    Info,
    Cinemora,
    Copy,
    /// The codec of the compression has chosen the format.
    CopyPressed,
    Overwrite,
    Frame(i32),
    SetSpeed(f64),
    SubtitlesOff,
    SubtitlesOn,
    SubtitlesFile,
    SetGain(u32),
    CopyAs(Export),
}

impl Action {
    fn opens(self) -> bool {
        matches!(self, Self::Speed | Self::Subtitles | Self::Sound | Self::Copy)
    }
}

pub fn speed_text(speed: f64) -> String {
    format!("{speed}×").replace('.', ",")
}

type Rows = Vec<(Action, MenuEntry)>;

pub struct Menu {
    window: slint::Weak<MainWindow>,
    player: Rc<RefCell<Player>>,
    compressor: Rc<Compressor>,
    rows: RefCell<Vec<Action>>,
    submenu: RefCell<Vec<Action>>,
    kind: Cell<MenuKind>,
}

fn row(icon: slint::Image, text: &str) -> MenuEntry {
    MenuEntry { icon, text: text.into(), ..Default::default() }
}

fn choice(text: impl Into<slint::SharedString>, checked: bool) -> MenuEntry {
    MenuEntry { text: text.into(), checked, ..Default::default() }
}

fn line() -> (Action, MenuEntry) {
    (Action::None, MenuEntry { separator: true, ..Default::default() })
}

impl Menu {
    pub fn install(window: &MainWindow, player: Rc<RefCell<Player>>, compressor: Rc<Compressor>) {
        let menu = Rc::new(Self {
            window: window.as_weak(),
            player,
            compressor,
            rows: RefCell::default(),
            submenu: RefCell::default(),
            kind: Cell::new(MenuKind::More),
        });
        let m = menu.clone();
        window.on_menu_requested(move |kind| m.open(kind));
        let m = menu.clone();
        window.on_submenu_requested(move |index| m.open_submenu(index));
        let m = menu.clone();
        window.on_menu_activated(move |index| m.activate(index));
        window.on_submenu_activated(move |index| {
            let action = menu.submenu.borrow().get(index as usize).copied();
            if let (Some(action), Some(window)) = (action, menu.window.upgrade()) {
                window.set_menu_open(false);
                menu.run(&window, action);
            }
        });
    }

    fn open(&self, kind: MenuKind) {
        let Some(window) = self.window.upgrade() else { return };
        let icons = window.global::<Icons>();
        let rows: Rows = match kind {
            MenuKind::More => self.more(&window),
            MenuKind::Save => {
                let player = self.player.borrow();
                let press = player.edit.press;
                let copy = row(icons.get_copy(), "Сохранить как копию");
                let copy = if press.on {
                    let format = press.options.codec.container().extension().to_uppercase();
                    (Action::CopyPressed, MenuEntry { trailing: format.into(), ..copy })
                } else {
                    (Action::Copy, MenuEntry { submenu: true, ..copy })
                };
                let original = MenuEntry { trailing: player.format().into(), ..row(icons.get_floppy_disk(), "Перезаписать оригинал") };
                vec![copy, (Action::Overwrite, original)]
            }
            MenuKind::Frame => {
                self.compressor.frame_entries(&icons).into_iter().enumerate().map(|(index, entry)| (Action::Frame(index as i32), entry)).collect()
            }
        };
        let (actions, entries): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        *self.rows.borrow_mut() = actions;
        self.kind.set(kind);
        window.set_menu_kind(kind);
        window.set_menu_entries(ModelRc::new(VecModel::from(entries)));
        window.set_submenu_of(-1);
        window.set_menu_open(true);
    }

    fn more(&self, window: &MainWindow) -> Rows {
        let player = self.player.borrow();
        let icons = window.global::<Icons>();
        let subtitles = match (player.subtitles.is_empty(), player.subtitles_enabled) {
            (true, _) => "нет",
            (_, true) => "вкл",
            _ => "выкл",
        };
        let opening = |icon, text: &str, trailing: String| MenuEntry { trailing: trailing.into(), submenu: true, ..row(icon, text) };
        let mut rows = vec![
            (Action::Speed, opening(icons.get_gauge(), "Скорость", speed_text(player.speed))),
            (Action::Subtitles, opening(icons.get_captions(), "Субтитры", subtitles.into())),
            (Action::Sound, opening(icons.get_volume_2(), "Звук", format!("{} %", player.settings.gain))),
            (Action::Repeat, MenuEntry { checked: player.repeat, ..row(icons.get_repeat(), "Повтор") }),
            line(),
            (Action::Snapshot, row(icons.get_camera(), "Снимок кадра")),
            (Action::Info, row(icons.get_info(), "Сведения")),
        ];
        if window.get_cinematics_available() {
            rows.push((Action::Cinemora, row(icons.get_external_link(), "Открыть в Cinemora")));
        }
        rows
    }

    fn open_submenu(&self, index: i32) {
        let Some(window) = self.window.upgrade() else { return };
        let Some(action) = self.rows.borrow().get(index as usize).copied() else { return };
        let player = self.player.borrow();
        let rows: Rows = match action {
            Action::Speed => SPEEDS.iter().map(|&speed| (Action::SetSpeed(speed), choice(speed_text(speed), speed == player.speed))).collect(),
            Action::Subtitles => {
                let mut rows = Vec::new();
                if !player.subtitles.is_empty() {
                    rows.push((Action::SubtitlesOff, choice("Выключены", !player.subtitles_enabled)));
                    rows.push((Action::SubtitlesOn, choice("Включены", player.subtitles_enabled)));
                }
                rows.push((Action::SubtitlesFile, choice("Открыть файл субтитров…", false)));
                rows
            }
            Action::Sound => GAINS
                .iter()
                .map(|&gain| {
                    let text = if gain == 100 { "Без усиления".to_string() } else { format!("Усиление {gain} %") };
                    (Action::SetGain(gain), choice(text, gain == player.settings.gain))
                })
                .collect(),
            Action::Copy => [(Export::Mp4, "MP4", "везде"), (Export::Webm, "WebM", "для сайтов"), (Export::Gif, "GIF", "без звука"), (Export::Webp, "WebP", "без звука")]
                .into_iter()
                .map(|(format, name, note)| (Action::CopyAs(format), MenuEntry { trailing: note.into(), ..choice(name, false) }))
                .collect(),
            _ => Vec::new(),
        };
        let (actions, entries): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        *self.submenu.borrow_mut() = actions;
        window.set_submenu_entries(ModelRc::new(VecModel::from(entries)));
        window.set_submenu_of(index);
    }

    fn activate(&self, index: i32) {
        let Some(window) = self.window.upgrade() else { return };
        let Some(action) = self.rows.borrow().get(index as usize).copied() else { return };
        if action.opens() {
            self.open_submenu(index);
        } else if action != Action::None {
            window.set_menu_open(false);
            self.run(&window, action);
        }
    }

    fn run(&self, window: &MainWindow, action: Action) {
        match action {
            Action::None | Action::Speed | Action::Subtitles | Action::Sound | Action::Copy => {}
            Action::Repeat => {
                let mut player = self.player.borrow_mut();
                player.repeat = !player.repeat;
                toast(window, if player.repeat { "Повтор включён" } else { "Повтор выключен" }, false);
            }
            Action::Snapshot => self.snapshot(window),
            Action::Info => self.info(window),
            Action::Cinemora => {
                let path = self.player.borrow().path.clone();
                if let Err(error) = silentium::apps::launch("cinemora", [&path]) {
                    toast(window, format!("Не удалось открыть Cinemora: {error}"), true);
                }
            }
            Action::Frame(row) => window.invoke_frame_picked(row),
            Action::CopyAs(format) => {
                save::copy(&self.player, Some(format));
            }
            Action::CopyPressed => {
                save::copy(&self.player, None);
            }
            Action::Overwrite => match save::overwrite_question(&self.player.borrow()) {
                Ok(question) => {
                    window.set_overwrite_text(question.into());
                    window.set_overwrite_asked(true);
                }
                Err(reason) => toast(window, reason, true),
            },
            Action::SetSpeed(speed) => {
                let (position, playing, open) = {
                    let mut player = self.player.borrow_mut();
                    player.speed = speed;
                    (player.current, player.playing, player.media.is_some())
                };
                if open {
                    Player::play_at(&self.player, position, playing);
                }
            }
            Action::SubtitlesOff | Action::SubtitlesOn => {
                let mut player = self.player.borrow_mut();
                player.subtitles_enabled = action == Action::SubtitlesOn;
                player.show_subtitles(window);
            }
            Action::SubtitlesFile => match silentium::file_dialog::open(window.window()) {
                Ok(Some(path)) => match subtitles::Subtitles::open(&path) {
                    Ok(subtitles) => {
                        let mut player = self.player.borrow_mut();
                        player.subtitles = subtitles;
                        player.subtitles_enabled = true;
                        player.show_subtitles(window);
                        toast(window, format!("Субтитры: {}", file_name(&path)), false);
                    }
                    Err(error) => toast(window, format!("Субтитры не прочитаны: {error}"), true),
                },
                Ok(None) => {}
                Err(error) => toast(window, format!("Не удалось открыть окно выбора: {error}"), true),
            },
            Action::SetGain(gain) => {
                let mut player = self.player.borrow_mut();
                player.settings.gain = gain;
                player.settings.save();
                player.show_volume();
            }
        }
    }

    fn snapshot(&self, window: &MainWindow) {
        if !Player::has_tools(&self.player) {
            return;
        }
        let player = self.player.borrow();
        let (Some(tools), Some(_)) = (player.tools.clone(), player.media) else { return };
        let (path, at) = (player.path.clone(), player.current);
        let target = save::snapshot_path(&path, at);
        let weak = window.as_weak();
        std::thread::spawn(move || {
            let result = tools.frame_at(&path, at).and_then(|picture| {
                let part = target.with_extension("png.part");
                picture.save_with_format(&part, image::ImageFormat::Png).map_err(std::io::Error::other)?;
                let published = silentium::files::publish_new(&part, &target);
                let _ = std::fs::remove_file(&part);
                published
            });
            let _ = weak.upgrade_in_event_loop(move |window| match result {
                Ok(()) => toast(&window, format!("Снимок сохранён: {}", file_name(&target)), false),
                Err(error) => toast(&window, format!("Снимок не сохранён: {error}"), true),
            });
        });
    }

    fn info(&self, window: &MainWindow) {
        if !Player::has_tools(&self.player) {
            return;
        }
        let player = self.player.borrow();
        let (Some(tools), Some(media)) = (player.tools.clone(), player.media) else { return };
        let path = player.path.clone();
        let weak = window.as_weak();
        std::thread::spawn(move || {
            let result = tools.describe(&path, &media);
            let _ = weak.upgrade_in_event_loop(move |window| match result {
                Ok(lines) => {
                    let lines: Vec<InfoLine> = lines.into_iter().map(|(label, value)| InfoLine { label: label.into(), value: value.into() }).collect();
                    window.set_info(ModelRc::new(VecModel::from(lines)));
                    window.set_info_shown(true);
                }
                Err(error) => toast(&window, format!("Сведения не прочитаны: {error}"), true),
            });
        });
    }
}
