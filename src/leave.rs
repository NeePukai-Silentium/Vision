//! Leaving a video whose edit isn't saved — for the start page, for another video, or closing the window — asks first.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;

use crate::folder::file_name;
use crate::player::{Opening, Player};
use crate::{LeaveAnswer, save};

/// Where the user goes from the open video.
#[derive(Clone, PartialEq)]
pub enum Leave {
    Home,
    Open(PathBuf, Opening),
    Close,
}

/// Goes there, or asks if something would be lost.
pub fn leave(player: &Rc<RefCell<Player>>, to: Leave) {
    let Some(window) = player.borrow().ui.upgrade() else { return };
    let (unsaved, writing) = (player.borrow().edit.unsaved(), window.get_exporting());
    // A file goes on being written while another video is watched, but not without Vision.
    let cut_off = writing && to == Leave::Close;
    if !unsaved && !cut_off {
        go(player, to);
        return;
    }
    let name = file_name(&player.borrow().path);
    let refused = if player.borrow().edit.changed() {
        save::overwritable(&player.borrow()).err()
    } else {
        Some("Вы изменили только имя: его получит копия".into())
    };
    let text = match (cut_off, unsaved) {
        (true, false) => "Если закрыть Vision сейчас, новый файл не сохранится.".into(),
        (true, true) => "Если закрыть Vision сейчас, не сохранятся ни новый файл, ни правки, сделанные после.".into(),
        _ if writing => format!("Правки «{name}» не сохранены. Сохранить их можно, когда допишется другой файл."),
        _ => format!("Правки «{name}» не сохранены."),
    };
    window.set_leave_text(text.into());
    window.set_leave_writing(cut_off);
    window.set_leave_refused(refused.unwrap_or_default().into());
    window.set_original_format(player.borrow().format().into());
    window.set_copy_format(save::own_format(&player.borrow()).extension().to_uppercase().into());
    window.set_overwrite_asked(false);
    window.set_menu_open(false);
    window.set_leave_asked(true);
    if to == Leave::Close {
        // Closed from the taskbar: the question must be seen.
        window.window().set_minimized(false);
        window.window().with_winit_window(|native| native.focus_window());
    }
    player.borrow_mut().leaving = Some(to);
}

fn go(player: &Rc<RefCell<Player>>, to: Leave) {
    player.borrow_mut().leaving = None;
    match to {
        Leave::Home => Player::go_home(player),
        Leave::Open(path, opening) => Player::open(player, path, false, opening),
        Leave::Close => {
            if let Some(window) = player.borrow().ui.upgrade() {
                let _ = window.hide();
            }
        }
    }
}

pub fn answer(player: &Rc<RefCell<Player>>, answer: LeaveAnswer) {
    let Some(window) = player.borrow().ui.upgrade() else { return };
    window.set_leave_asked(false);
    let started = match answer {
        LeaveAnswer::Cancel => false,
        LeaveAnswer::Wait => true,
        LeaveAnswer::Discard => {
            let to = player.borrow_mut().leaving.take();
            if let Some(to) = to {
                go(player, to);
            }
            return;
        }
        // It leaves when the file is written: if that fails, the edit is still here.
        LeaveAnswer::Copy => save::copy(player, None),
        LeaveAnswer::Overwrite => save::overwrite(player),
    };
    if !started {
        player.borrow_mut().leaving = None;
    }
}

/// The file is written, or could not be: goes where the user was going. `generation` — of the video it was made from.
/// `true`: that video is still open, the user stays with it, and all of its edit is in files.
pub fn written(player: &Rc<RefCell<Player>>, generation: u64, ok: bool) -> bool {
    let to = {
        let mut state = player.borrow_mut();
        if state.generation == generation {
            state.edit.saved(ok);
            if let Some(window) = state.ui.upgrade() {
                window.set_unsaved(state.edit.unsaved());
            }
        }
        state.leaving.take()
    };
    let asked = player.borrow().ui.upgrade().is_some_and(|window| {
        let asked = window.get_leave_asked();
        window.set_leave_asked(false);
        asked
    });
    // A question on screen is asked anew: what it says may no longer be so.
    if let Some(to) = to.filter(|_| ok || asked) {
        leave(player, to);
        return false;
    }
    let state = player.borrow();
    state.generation == generation && !state.edit.unsaved()
}

/// The video under the edit has been replaced by it, so there is nothing to ask about. `false`: the user stays.
pub fn replaced(player: &Rc<RefCell<Player>>) -> bool {
    if let Some(window) = player.borrow().ui.upgrade() {
        window.set_leave_asked(false);
    }
    let to = player.borrow_mut().leaving.take();
    let leaves = to.is_some();
    if let Some(to) = to {
        go(player, to);
    }
    leaves
}
