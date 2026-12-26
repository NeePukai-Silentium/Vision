//! `.ini` files in the debug panel's format (see Ecosystem.md, «Панель отладки»):
//! `key = value` lines; `[Section]`, comment lines (`;`, `#`) and their `@name` / `@choices` hints are skipped.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, Once};
use std::time::{Duration, SystemTime};

/// `key = value` pairs in file order.
pub fn values(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(['[', ';', '#']))
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            Some((key.trim().to_string(), value.trim().to_string()))
        })
        .collect()
}

/// A file read again whenever its modification time changes.
pub struct IniFile {
    pub path: PathBuf,
    modified: Option<SystemTime>,
}

impl IniFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path, modified: None }
    }

    /// The new contents, if the file changed since the last call (the first call always reads it).
    pub fn changed(&mut self) -> Option<Vec<(String, String)>> {
        let modified = std::fs::metadata(&self.path).and_then(|meta| meta.modified()).ok();
        if modified.is_none() || modified == self.modified {
            return None;
        }
        self.modified = modified;
        std::fs::read_to_string(&self.path).ok().map(|text| values(&text))
    }

    /// A relative path from the file, counted from the file's folder.
    pub fn resolve(&self, relative: &str) -> PathBuf {
        self.path.parent().unwrap_or(Path::new(".")).join(relative)
    }
}

/// Folder of the running exe.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// A file of the development setup, counted from the app's `<App>\build\release\` as before: `..\..\tests\theme.ini`
/// is the app's own settings and `..\..\..\Core\tests\styles.ini` the shared ones. The folder is the one the build was
/// made from (the development build runs installed, from `Programs\Silentium\<App>`, see `install_self`).
/// Only in builds with the `dev` feature; `None` when the file isn't there.
pub fn dev_file(relative: &str) -> Option<PathBuf> {
    if !cfg!(feature = "dev") {
        return None;
    }
    dev_tree()?;
    let release = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.join(r"build\release");
    let path = lexical(&release, relative);
    path.exists().then_some(path)
}

/// The ecosystem folder the development build was made from (it has `Core\` and `_<App>\`); `None` in a normal build
/// and on another computer.
pub fn dev_tree() -> Option<PathBuf> {
    if !cfg!(feature = "dev") {
        return None;
    }
    ask_tree();
    let mut there = TREE.lock().unwrap_or_else(|error| error.into_inner());
    if there.is_none() && !WAITED.swap(true, Ordering::Relaxed) {
        there = TREE_ANSWERED.wait_timeout_while(there, TREE_PATIENCE, |there| there.is_none()).unwrap_or_else(|error| error.into_inner()).0;
    }
    if *there == Some(true) { tree_path().map(Path::to_path_buf) } else { None }
}

/// The tree lies where the owner keeps it, maybe on a hard disk that has gone to sleep and needs seconds to wake: the
/// window doesn't wait for it. The first question waits this long, the later ones not at all.
const TREE_PATIENCE: Duration = Duration::from_millis(30);
static WAITED: AtomicBool = AtomicBool::new(false);
/// Whether the tree is there; `None` while the disk hasn't answered.
static TREE: Mutex<Option<bool>> = Mutex::new(None);
static TREE_ANSWERED: Condvar = Condvar::new();

fn tree_path() -> Option<&'static Path> {
    // CARGO_MANIFEST_DIR is `<tree>\_<App>\public`.
    Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent()
}

fn ask_tree() {
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        std::thread::spawn(|| {
            let there = tree_path().is_some_and(|tree| tree.join("Core").is_dir());
            *TREE.lock().unwrap_or_else(|error| error.into_inner()) = Some(there);
            TREE_ANSWERED.notify_all();
        });
    });
}

/// Calls `run` (on its own thread) when the disk with the tree wakes: what `dev_file` said before that may be wrong.
/// Never in a normal build, nor when the disk has already answered.
pub fn when_tree_wakes(run: impl FnOnce() + Send + 'static) {
    if !cfg!(feature = "dev") {
        return;
    }
    ask_tree();
    if TREE.lock().unwrap_or_else(|error| error.into_inner()).is_some() {
        return;
    }
    std::thread::spawn(move || {
        let there = TREE.lock().unwrap_or_else(|error| error.into_inner());
        let there = *TREE_ANSWERED.wait_while(there, |there| there.is_none()).unwrap_or_else(|error| error.into_inner());
        if there == Some(true) {
            run();
        }
    });
}

/// `base` joined with `relative`, its `..` resolved by name (the folders on the way need not exist).
fn lexical(base: &Path, relative: &str) -> PathBuf {
    let mut path = base.to_path_buf();
    for part in Path::new(relative).components() {
        match part {
            std::path::Component::ParentDir => {
                path.pop();
            }
            std::path::Component::CurDir => {}
            other => path.push(other),
        }
    }
    path
}

/// `%APPDATA%\Silentium\<app>\`, where settings live (see Ecosystem.md, «Установка»).
pub fn settings_dir(app: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("APPDATA")?).join("Silentium").join(app);
    Some(dir)
}

/// "RRGGBB" or "RRGGBBAA".
pub fn parse_color(value: &str) -> Option<slint::Color> {
    if !matches!(value.len(), 6 | 8) {
        return None;
    }
    let number = u32::from_str_radix(value, 16).ok()?;
    let (rgb, alpha) = if value.len() == 6 { (number, 255) } else { (number >> 8, number & 0xff) };
    Some(slint::Color::from_argb_u8(alpha as u8, (rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8))
}

/// A number from the file, kept within `min..=max`.
pub fn number(value: &str, min: f32, max: f32) -> Option<f32> {
    value.parse::<f32>().ok().map(|n| n.clamp(min, max))
}
