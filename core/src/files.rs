use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM, FIND_FIRST_EX_LARGE_FETCH,
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, WIN32_FIND_DATAW,
};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
use windows::core::PCWSTR;

pub fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

pub struct Entry {
    pub path: PathBuf,
    pub bytes: u64,
    pub modified: u64,
    pub attributes: u32,
}

impl Entry {
    pub fn directory(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    pub fn reparse_point(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }

    pub fn hidden_or_system(&self) -> bool {
        self.attributes & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0
    }
}

pub fn walk_fast(directory: &Path, mut visit: impl FnMut(Entry)) -> windows::core::Result<()> {
    let pattern = wide(&directory.join("*"));
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: the terminated pattern and writable WIN32_FIND_DATAW live until the call returns.
    let handle = match unsafe {
        FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            (&mut data as *mut WIN32_FIND_DATAW).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    } {
        Ok(handle) => handle,
        Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() && directory.is_dir() => return Ok(()),
        Err(error) => return Err(error),
    };
    let result = loop {
        let name = &data.cFileName[..data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len())];
        if name != [46] && name != [46, 46] {
            let ticks = (u64::from(data.ftLastWriteTime.dwHighDateTime) << 32) | u64::from(data.ftLastWriteTime.dwLowDateTime);
            visit(Entry {
                path: directory.join(OsString::from_wide(name)),
                bytes: (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow),
                modified: (ticks / 10_000_000).saturating_sub(11_644_473_600),
                attributes: data.dwFileAttributes,
            });
        }
        // SAFETY: the search handle is live and data is writable.
        match unsafe { FindNextFileW(handle, &mut data) } {
            Ok(()) => {}
            Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult() => break Ok(()),
            Err(error) => break Err(error),
        }
    };
    // SAFETY: the handle was returned by FindFirstFileExW and has not been closed.
    unsafe { FindClose(handle) }?;
    result
}

pub fn background_priority() {
    // SAFETY: the thread is dedicated to the current job.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
}

pub fn local_drives() -> Vec<(PathBuf, u64)> {
    // SAFETY: GetLogicalDrives has no pointer arguments.
    let mask = unsafe { GetLogicalDrives() };
    (b'A'..=b'Z')
        .filter_map(|letter| {
            if mask & (1 << (letter - b'A')) == 0 {
                return None;
            }
            let path = PathBuf::from(format!("{}:\\", char::from(letter)));
            let name = wide(&path);
            // SAFETY: name is terminated and the output counters are writable.
            unsafe {
                // DRIVE_REMOVABLE = 2, DRIVE_FIXED = 3.
                if !matches!(GetDriveTypeW(PCWSTR(name.as_ptr())), 2 | 3) {
                    return None;
                }
                let (mut total, mut free) = (0u64, 0u64);
                let _ = GetDiskFreeSpaceExW(PCWSTR(name.as_ptr()), None, Some(&mut total), Some(&mut free));
                Some((path, total.saturating_sub(free)))
            }
        })
        .collect()
}

/// The name typed for a file, as Windows takes it, or why there can be no such name.
pub fn checked_name(typed: &str) -> Result<String, String> {
    let name = typed.trim().trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return Err("Введите имя".into());
    }
    if name.contains(char::is_control) {
        return Err("В имени есть невидимый знак".into());
    }
    if let Some(sign) = name.chars().find(|&sign| r#"\/:*?"<>|"#.contains(sign)) {
        return Err(format!("В имени нельзя использовать «{sign}»"));
    }
    let device = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |prefix: &str| device.strip_prefix(prefix).is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit());
    if matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        return Err(format!("Имя «{name}» занято Windows"));
    }
    if name.encode_utf16().count() > 255 {
        return Err("Слишком длинное имя".into());
    }
    Ok(name.to_owned())
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_neighbor(path, bytes, |temp, target| std::fs::rename(temp, target))
}

/// `atomic_write` of a file whose folder may not be there yet.
pub fn keep(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    atomic_write(path, bytes)
}

pub fn atomic_create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_neighbor(path, bytes, publish_new)
}

pub fn publish_new(temp: &Path, target: &Path) -> io::Result<()> {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
    use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
    let (from, to) = (wide(temp), wide(target));
    // SAFETY: both paths are terminated. With no flags, Windows refuses to replace an existing target.
    unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVE_FILE_FLAGS(0)) }.map_err(|error| {
        if matches!(error.code(), code if code == ERROR_ALREADY_EXISTS.to_hresult() || code == ERROR_FILE_EXISTS.to_hresult()) {
            io::Error::new(io::ErrorKind::AlreadyExists, error)
        } else {
            io::Error::other(error)
        }
    })
}

fn write_neighbor(path: &Path, bytes: &[u8], publish: impl FnOnce(&Path, &Path) -> io::Result<()>) -> io::Result<()> {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "У файла нет папки"))?;
    let (temp, mut file) = loop {
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".silentium-{}-{index}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| publish(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_refuses_what_windows_does() {
        assert_eq!(checked_name(" Отпуск 2.0. ").unwrap(), "Отпуск 2.0");
        for bad in ["", "  ", "...", "a/b", "a:b", "что?", "a\tb", "con", "COM1", "nul.x", "LPT9.md"] {
            assert!(checked_name(bad).is_err(), "{bad:?}");
        }
        assert!(checked_name("console").is_ok());
        assert!(checked_name(&"я".repeat(300)).is_err());
    }

    #[test]
    fn failed_publication_keeps_the_old_file_and_cleans_up_the_temporary_one() {
        let dir = std::env::temp_dir().join(format!("silentium-files-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("файл.txt");
        atomic_create(&path, b"first").unwrap();
        assert_eq!(atomic_create(&path, b"collision").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        let stopped = write_neighbor(&path, b"interrupted", |_, _| Err(io::Error::from(io::ErrorKind::Interrupted)));
        assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        atomic_write(&path, b"replacement").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
