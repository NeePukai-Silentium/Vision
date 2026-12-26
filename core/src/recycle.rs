//! Moving files to the Windows Recycle Bin (they can be restored from there), and keeping a file's dates
//! when a new version replaces it.
//! Cargo.toml: windows with Win32_UI_Shell and Win32_Foundation.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

/// Sends one file or folder to the Recycle Bin without asking (the app asked already).
pub fn to_recycle_bin(path: &Path) -> io::Result<()> {
    use windows::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW};
    let absolute = std::path::absolute(path)?;
    if !absolute.exists() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "Файл не найден"));
    }
    // The list of paths ends with two zeros.
    let mut from: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    from.extend([0, 0]);
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: windows::core::PCWSTR(from.as_ptr()),
        // Too large for the Recycle Bin, or a disk without one: Windows asks before it deletes for good.
        fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0 | FOF_SILENT.0 | FOF_WANTNUKEWARNING.0) as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut operation) };
    if code != 0 {
        return Err(io::Error::other(format!("Не удалось переместить в Корзину (код {code})")));
    }
    if operation.fAnyOperationsAborted.as_bool() || absolute.exists() {
        return Err(io::Error::other("Перемещение в Корзину отменено"));
    }
    Ok(())
}

/// The creation and change dates of a file, to put back on its replacement.
#[derive(Clone, Copy, Debug)]
pub struct Dates {
    pub created: Option<std::time::SystemTime>,
    pub modified: Option<std::time::SystemTime>,
}

pub fn dates(path: &Path) -> io::Result<Dates> {
    let meta = std::fs::metadata(path)?;
    Ok(Dates { created: meta.created().ok(), modified: meta.modified().ok() })
}

/// Puts the creation date back (and the change date, if `keep_modified`).
pub fn restore_dates(path: &Path, dates: Dates, keep_modified: bool) -> io::Result<()> {
    use std::os::windows::fs::FileTimesExt;
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    let mut times = std::fs::FileTimes::new();
    if let Some(created) = dates.created {
        times = times.set_created(created);
    }
    if keep_modified && let Some(modified) = dates.modified {
        times = times.set_modified(modified);
    }
    file.set_times(times)
}
