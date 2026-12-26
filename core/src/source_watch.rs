use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};
use windows::core::{HSTRING, PCWSTR};

static WATCH_ID: AtomicU64 = AtomicU64::new(1);

struct Stop(usize);

impl Stop {
    fn handle(&self) -> HANDLE {
        HANDLE(self.0 as _)
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        // SAFETY: this is the owned manual-reset event and the last reference has expired.
        let _ = unsafe { CloseHandle(self.handle()) };
    }
}

pub struct Watch {
    id: u64,
    stop: Arc<Stop>,
}

impl Watch {
    pub fn start(directories: Vec<(PathBuf, bool)>, changed: impl Fn(u64) + Send + Sync + 'static) -> windows::core::Result<Self> {
        Self::start_inner(directories, false, changed)
    }

    #[allow(dead_code)]
    pub fn file_writes(directory: PathBuf, changed: impl Fn(u64) + Send + Sync + 'static) -> windows::core::Result<Self> {
        Self::start_inner(vec![(directory, false)], true, changed)
    }

    fn start_inner(
        directories: Vec<(PathBuf, bool)>,
        direct_files: bool,
        changed: impl Fn(u64) + Send + Sync + 'static,
    ) -> windows::core::Result<Self> {
        // SAFETY: no security override or name is supplied, so Windows creates a private manual-reset event.
        let stop = Arc::new(Stop(unsafe { CreateEventW(None, true, false, PCWSTR::null()) }?.0 as usize));
        let id = WATCH_ID.fetch_add(1, Ordering::Relaxed);
        let changed = Arc::new(changed);
        for group in directories.chunks(63) {
            let handles: Vec<usize> = group
                .iter()
                .filter_map(|(path, subtree)| {
                    let name = HSTRING::from(path.as_os_str());
                    let changes = if *subtree || direct_files {
                        FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE
                    } else {
                        FILE_NOTIFY_CHANGE_DIR_NAME
                    };
                    // SAFETY: the UTF-16 path lives through the call; the new handle is owned by the worker.
                    unsafe { FindFirstChangeNotificationW(&name, *subtree, changes) }.ok().map(|handle| handle.0 as usize)
                })
                .collect();
            if handles.is_empty() {
                continue;
            }
            let stop = stop.clone();
            let changed = changed.clone();
            std::thread::spawn(move || {
                let mut handles: Vec<_> =
                    std::iter::once(stop.handle()).chain(handles.into_iter().map(|handle| HANDLE(handle as _))).collect();
                loop {
                    // SAFETY: the complete handle list remains open and holds at most MAXIMUM_WAIT_OBJECTS entries.
                    let signalled = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) }.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
                    if signalled == 0 || signalled >= handles.len() {
                        break;
                    }
                    // SAFETY: signalled is a live change-notification handle rather than the stop event.
                    if unsafe { FindNextChangeNotification(handles[signalled]) }.is_err() {
                        let handle = handles.remove(signalled);
                        // SAFETY: removed from the wait list and closed exactly once.
                        let _ = unsafe { FindCloseChangeNotification(handle) };
                    }
                    changed(id);
                    if handles.len() == 1 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                for handle in handles.into_iter().skip(1) {
                    // SAFETY: this worker owns the remaining change notification handles.
                    let _ = unsafe { FindCloseChangeNotification(handle) };
                }
            });
        }
        Ok(Self { id, stop })
    }

    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the event stays open until all waiting workers leave and release their references.
        let _ = unsafe { SetEvent(self.stop.handle()) };
    }
}
