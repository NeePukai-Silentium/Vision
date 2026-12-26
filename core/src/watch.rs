//! Noticing changed files without polling: Windows wakes a sleeping thread when something in a folder changes
//! (a write, a rename, a new or deleted file). While nothing changes, it costs nothing.

use std::path::PathBuf;

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification,
    FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::core::HSTRING;

/// Calls `on_change` (on the watching thread) every time something changes in one of `folders`. Folders that
/// don't exist yet are skipped. The threads live as long as the process.
pub fn folders(folders: Vec<PathBuf>, on_change: impl Fn() + Send + Sync + 'static) {
    let on_change = std::sync::Arc::new(on_change);
    let mut seen = Vec::new();
    for folder in folders {
        if seen.contains(&folder) || !folder.is_dir() {
            continue;
        }
        seen.push(folder.clone());
        let on_change = on_change.clone();
        std::thread::spawn(move || watch(&folder, &*on_change));
    }
}

fn watch(folder: &std::path::Path, on_change: &(dyn Fn() + Send + Sync)) {
    let filter = FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE;
    // SAFETY: the path is a valid string for the call; the handle is closed below.
    let Ok(handle): Result<HANDLE, _> = (unsafe { FindFirstChangeNotificationW(&HSTRING::from(folder.as_os_str()), false, filter) }) else {
        return;
    };
    loop {
        // SAFETY: `handle` is the live notification handle of this thread.
        if unsafe { WaitForSingleObject(handle, INFINITE) } != WAIT_OBJECT_0 {
            break;
        }
        // Editors often write a file in several steps: let them finish, then read once.
        std::thread::sleep(std::time::Duration::from_millis(40));
        on_change();
        // SAFETY: as above.
        if unsafe { FindNextChangeNotification(handle) }.is_err() {
            break;
        }
    }
    // SAFETY: as above; it is not used after this.
    let _ = unsafe { FindCloseChangeNotification(handle) };
}
