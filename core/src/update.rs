//! An app's updates. Every app has its own repository on GitHub with `release.json`: the last version, where it is and
//! its SHA-256 (see Ecosystem.md, «Обновления»). A few seconds after its start the app looks there. A new version is
//! offered once; turned down, it waits as a button in the settings. Agreed to, it is downloaded, checked, put in place
//! (`install_self`, `--install`) and started instead of the old one.
//!
//! The app exports `Updates` and `UpdateState` from its main `.slint` (`core/ui/components/updates.slint`) and includes
//! this file with `#[path = "../core/src/update.rs"] mod update;`. Cargo.toml: sha2, windows Win32_Networking_WinHttp.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use slint::{ComponentHandle, Global};

use crate::silentium::manifest::{Manifest, newer, shown_version};
use crate::silentium::apps::{GITHUB, data_folder};
use crate::silentium::{files, install_self};
use crate::{UpdateState, Updates};

#[path = "http.rs"]
mod http;

/// The app opens first, then looks for updates.
const PATIENCE: Duration = Duration::from_secs(3);
const MAX_TEXT: u64 = 1024 * 1024;

/// A file on GitHub.
#[derive(Clone, Debug, Deserialize)]
pub struct Package {
    #[serde(default)]
    pub id: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

/// `apps.json` of the launcher's repository: where the repositories of the apps are now, and the shared components.
#[derive(Deserialize)]
struct List {
    apps: Vec<Place>,
    #[serde(default)]
    components: Vec<Package>,
}

#[derive(Deserialize)]
struct Place {
    id: String,
    repo: String,
}

fn read<T: serde::de::DeserializeOwned>(repo: &str, file: &str) -> io::Result<T> {
    let mut bytes = Vec::new();
    http::download(&format!("{GITHUB}/{repo}/main/{file}"), MAX_TEXT, &mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// The last version of the app. A repository that was renamed is found by the app's id.
fn last_release(id: &str, repo: &str) -> io::Result<Package> {
    // A check of the development build: the version in this file is offered instead.
    if let Some(file) = crate::silentium::config::dev_file(r"..\..\tests\release.json") {
        return Ok(serde_json::from_slice(&fs::read(file)?)?);
    }
    let found = read::<Package>(repo, "release.json").or_else(|error| {
        let list: List = read("Silentium", "apps.json")?;
        let place = list.apps.into_iter().find(|place| place.id == id && place.repo != repo).ok_or(error)?;
        read(&place.repo, "release.json")
    })?;
    if found.id == id { Ok(found) } else { Err(io::Error::other("Не то приложение")) }
}

/// Counts what goes through it, for the progress on the screen and for the check.
struct Counted<'a> {
    file: File,
    sum: Sha256,
    done: u64,
    size: u64,
    told: u64,
    progress: &'a dyn Fn(f32),
}

impl Write for Counted<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.file.write_all(bytes)?;
        self.sum.update(bytes);
        self.done += bytes.len() as u64;
        let percent = self.done * 100 / self.size.max(1);
        if percent != self.told {
            self.told = percent;
            (self.progress)(percent as f32 / 100.0);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Downloads the package into `target` and checks that it is the one that was published.
fn fetch(package: &Package, target: &Path, progress: &dyn Fn(f32)) -> io::Result<()> {
    let mut output = Counted { file: File::create(target)?, sum: Sha256::new(), done: 0, size: package.size, told: 0, progress };
    http::download(&package.url, package.size, &mut output)?;
    let sum: String = output.sum.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if output.done != package.size || !sum.eq_ignore_ascii_case(&package.sha256) {
        return Err(io::Error::other("Файл скачался с ошибкой"));
    }
    output.file.sync_all()
}

/// A folder of our own for what is being downloaded, on the disk where it will stand; gone with this.
struct Staging(PathBuf);

impl Staging {
    fn new() -> io::Result<Self> {
        let root = install_self::root()?;
        let folder = root.join(".staging").join(format!("update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn quiet(program: &Path) -> Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    command
}

fn install(manifest: &Manifest, package: &Package, progress: &dyn Fn(f32)) -> io::Result<()> {
    let staging = Staging::new()?;
    let exe = staging.0.join(&manifest.exe);
    fetch(package, &exe, progress)?;
    if quiet(&exe).arg("--install").status()?.success() { Ok(()) } else { Err(io::Error::other("Новая версия не установилась")) }
}

/// Puts a shared component (FFmpeg) where all the apps look for it. For an app that was downloaded without the launcher.
#[allow(dead_code)]
pub fn install_component(id: &str, progress: &dyn Fn(f32)) -> io::Result<()> {
    let list: List = read("Silentium", "apps.json")?;
    let package = list.components.into_iter().find(|component| component.id == id).ok_or_else(|| io::Error::other("Компонент не найден"))?;
    let root = install_self::root()?;
    let staging = Staging::new()?;
    let (archive, folder) = (staging.0.join("component.zip"), staging.0.join(id));
    fetch(&package, &archive, progress)?;
    fs::create_dir(&folder)?;
    // Windows 10 and 11 have it; it unpacks zip too.
    let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join(r"System32\tar.exe");
    if !quiet(&tar).arg("-xf").arg(&archive).arg("-C").arg(&folder).status()?.success() {
        return Err(io::Error::other("Архив не распаковался"));
    }
    // The launcher removes the component with its last app.
    files::atomic_write(&folder.join(".silentium-component"), id.as_bytes())?;
    let _lock = install_self::lock(&root)?;
    let target = root.join("Shared").join(id);
    if target.is_dir() {
        // Somebody has removed a part of it, or another app has just brought it.
        return fill(&folder, &target);
    }
    fs::create_dir_all(root.join("Shared"))?;
    fs::rename(&folder, &target)
}

/// Moves the files that `target` lacks out of `folder`; what is there stays.
fn fill(folder: &Path, target: &Path) -> io::Result<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(folder)? {
        let (from, to) = { let entry = entry?; (entry.path(), target.join(entry.file_name())) };
        if from.is_dir() {
            fill(&from, &to)?;
        } else if !to.exists() {
            fs::rename(&from, &to)?;
        }
    }
    Ok(())
}

/// The version that was turned down: it isn't offered at the start any more.
fn refused_file(manifest: &Manifest) -> Option<PathBuf> {
    Some(data_folder(&manifest.name)?.join("refused-update.txt"))
}

/// Looks for an update and does what the user decides. `text`: the app's `silentium.toml`; `repo`: its repository.
/// `leave` closes the window for the new version and says what to start it with. Its second argument: the user has just
/// asked for it; else it may answer `None` when the user would lose their place, and a button waits on the screen.
pub fn watch<C>(window: &C, text: &str, repo: &'static str, leave: impl Fn(&C, bool) -> Option<Vec<OsString>> + 'static)
where
    C: ComponentHandle + 'static,
    for<'a> Updates<'a>: Global<'a, C>,
{
    let Ok(manifest) = Manifest::parse(text) else { return };
    let updates = window.global::<Updates>();
    updates.set_current(shown_version(&manifest.version).into());
    // Pictures for checks need no network; how an update looks is seen there too.
    if cfg!(feature = "dev") && std::env::var_os("SILENTIUM_SNAPSHOT").is_some() {
        if std::env::var_os("SILENTIUM_SHOW_UPDATE").is_some() {
            updates.set_version("Rubedo 9.9.9".into());
            updates.set_state(UpdateState::Available);
            updates.set_offered(true);
        }
        return;
    }
    let found: Rc<std::cell::RefCell<Option<Package>>> = Rc::default();

    let refused = refused_file(&manifest);
    let (package, file) = (found.clone(), refused.clone());
    updates.on_dismissed(move || {
        if let (Some(package), Some(file)) = (&*package.borrow(), &file) {
            let _ = files::keep(file, package.version.as_bytes());
        }
    });

    let leave = Rc::new(leave);
    let (weak, own, closes) = (window.as_weak(), manifest.clone(), leave.clone());
    let go = Rc::new(move |asked: bool| {
        let Some(window) = weak.upgrade() else { return };
        match closes(&window, asked) {
            Some(args) => drop(install_self::restart(&own, &args)),
            None => {
                let updates = window.global::<Updates>();
                updates.set_state(UpdateState::Ready);
                updates.set_offered(true);
            }
        }
    });
    let restart = go.clone();
    updates.on_restarted(move || restart(true));

    let (weak, package, own) = (window.as_weak(), found.clone(), manifest.clone());
    updates.on_accepted(move || {
        let (Some(window), Some(package)) = (weak.upgrade(), package.borrow().clone()) else { return };
        let updates = window.global::<Updates>();
        updates.set_progress(0.0);
        updates.set_state(UpdateState::Loading);
        updates.set_offered(true);
        let (weak, own) = (window.as_weak(), own.clone());
        std::thread::spawn(move || {
            let bar = weak.clone();
            let done = install(&own, &package, &|part| {
                let _ = bar.upgrade_in_event_loop(move |window| window.global::<Updates>().set_progress(part));
            });
            let _ = weak.upgrade_in_event_loop(move |window| {
                let updates = window.global::<Updates>();
                match done {
                    Ok(()) => updates.invoke_installed(),
                    Err(error) => {
                        updates.set_problem(error.to_string().into());
                        updates.set_state(UpdateState::Failed);
                    }
                }
            });
        });
    });
    updates.on_installed(move || go(false));

    // The check goes in its thread; what it found comes back through `noticed`.
    let (weak, own) = (window.as_weak(), manifest.version.clone());
    let answer: std::sync::Arc<std::sync::Mutex<Option<Package>>> = Default::default();
    let told = answer.clone();
    updates.on_noticed(move || {
        let (Some(window), Some(package)) = (weak.upgrade(), told.lock().ok().and_then(|mut told| told.take())) else { return };
        let updates = window.global::<Updates>();
        updates.set_version(shown_version(&package.version).into());
        updates.set_state(UpdateState::Available);
        let known = refused.as_deref().and_then(|file| fs::read_to_string(file).ok()).is_some_and(|known| known.trim() == package.version);
        updates.set_offered(!known);
        found.replace(Some(package));
    });
    let weak = window.as_weak();
    std::thread::spawn(move || {
        std::thread::sleep(PATIENCE);
        // No connection, nothing published yet: nothing to say.
        let Ok(package) = last_release(&manifest.id, repo) else { return };
        if !newer(&own, &package.version) {
            return;
        }
        if let Ok(mut answer) = answer.lock() {
            answer.replace(package);
        }
        let _ = weak.upgrade_in_event_loop(|window| window.global::<Updates>().invoke_noticed());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_component_gets_back_only_what_it_lacks() {
        let root = std::env::temp_dir().join(format!("silentium-fill-{}", std::process::id()));
        let (new, old) = (root.join("new"), root.join("old"));
        fs::create_dir_all(new.join("bin")).unwrap();
        fs::create_dir_all(&old).unwrap();
        fs::write(new.join(r"bin\ffmpeg.exe"), "new").unwrap();
        fs::write(new.join("licence"), "new").unwrap();
        fs::write(old.join("licence"), "old").unwrap();
        fill(&new, &old).unwrap();
        assert_eq!(fs::read_to_string(old.join(r"bin\ffmpeg.exe")).unwrap(), "new");
        assert_eq!(fs::read_to_string(old.join("licence")).unwrap(), "old");
        fs::remove_dir_all(root).unwrap();
    }
}
