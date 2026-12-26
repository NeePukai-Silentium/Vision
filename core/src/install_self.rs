//! An app installs itself, like an installer (see Ecosystem.md, «Установка»). Every app calls `on_start` first thing in
//! `main` with its `silentium.toml`:
//!
//! - `--install-dev` — the build script installs a development build: it is copied to
//!   `%LOCALAPPDATA%\Programs\Silentium\<App>\<id>.exe` with its manifest, written to `installed.toml` and registered in
//!   Windows (Start menu, «Приложения», the files it opens), then the process ends. The launcher goes to
//!   `Programs\Silentium\Silentium\silentium.exe`, its service copy, with only a Start menu shortcut.
//! - `--uninstall-self` — «Удалить» in Windows when no launcher is installed: the records go, and the app's folder after
//!   the process ends.
//! - `--install` — the same for a new version that the app has downloaded (`update.rs`).
//! - A normal build started anywhere but its place (a download) does the same as `--install-dev` and restarts from there
//!   with the same arguments. An installed copy that is as new or newer is started instead. A copy the user pointed the
//!   launcher to (`installed.toml` holds its full path) stays where it is, and so does a build in its source tree.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::apps::{self, InstalledApp, InstalledApps};
use super::files;
use super::manifest::{Manifest, newer, version};
use super::registration;

const LAUNCHER: &str = "silentium";

pub fn on_start(text: &str) {
    let Ok(manifest) = Manifest::parse(text) else { return };
    super::errors::keep(&manifest.name, &manifest.version);
    wait_for_the_old_one();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--install-dev" || arg == "--install") {
        let code = match install(&manifest, text) {
            Ok(target) => {
                println!("{}", target.display());
                0
            }
            Err(error) => {
                eprintln!("{error}");
                1
            }
        };
        std::process::exit(code);
    }
    if args.first().is_some_and(|arg| arg == "--warm-up") {
        std::process::exit(0);
    }
    if args.first().is_some_and(|arg| arg == "--uninstall-self") {
        let code = if uninstall_self(&manifest).is_ok() { 0 } else { 1 };
        std::process::exit(code);
    }
    let Ok(current) = std::env::current_exe() else { return };
    let Some(root) = apps::install_root() else { return };
    let home = root.join(&manifest.name).join(&manifest.exe);
    if same_name(&current, &home) {
        let (root, manifest, current) = (root.clone(), manifest.clone(), current.clone());
        std::thread::spawn(move || {
            // After the window has opened.
            std::thread::sleep(Duration::from_secs(2));
            for old in asides(&current) {
                let _ = fs::remove_file(old);
            }
            if manifest.id != LAUNCHER {
                let _ = keep_registered(&root, &manifest, &current);
            }
        });
        return;
    }
    if cfg!(feature = "dev") || manifest.id == LAUNCHER {
        return;
    }
    if placed(&root, &manifest, &current) || in_source_tree(&current) {
        return;
    }
    let target = home;
    let installed = records(&root).ok().and_then(|records| records.get(&manifest.id).map(|app| app.version.clone()));
    let up_to_date = target.is_file() && installed.is_some_and(|version| !newer(&version, &manifest.version));
    if up_to_date || install(&manifest, text).is_ok() {
        // Start the installed copy with the same file; on failure the app just runs from here.
        if Command::new(&target).args(&args).spawn().is_ok() {
            std::process::exit(0);
        }
    }
}

pub fn root() -> io::Result<PathBuf> {
    apps::install_root().ok_or_else(|| io::Error::other("Нет папки %LOCALAPPDATA%"))
}

/// The process that started this one to take its place after an update (`restart`).
const AFTER: &str = "SILENTIUM_AFTER";

/// Starts the installed copy of the app; it waits until this process has ended and written what it had to.
pub fn restart(manifest: &Manifest, args: &[OsString]) -> io::Result<()> {
    let root = root()?;
    let exe = root.join(&manifest.name).join(&manifest.exe);
    Command::new(exe).args(args).env(AFTER, std::process::id().to_string()).spawn().map(drop)
}

fn wait_for_the_old_one() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    let Some(process) = std::env::var(AFTER).ok().and_then(|id| id.parse().ok()) else { return };
    // SAFETY: no other thread runs yet; the handle is closed right after the wait. A process that is gone has none.
    unsafe {
        std::env::remove_var(AFTER);
        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, process) {
            WaitForSingleObject(process, 15_000);
            let _ = CloseHandle(process);
        }
    }
}

/// Writes the app's records in Windows again when they are missing or tell of another version (cleaned out, made by a
/// build that ran in a sandbox with its own registry): the files it opens and its line in «Приложения».
pub fn keep_registered(root: &Path, manifest: &Manifest, exe: &Path) -> io::Result<()> {
    if registration::registered(root, manifest, exe) {
        return Ok(());
    }
    registration::register_at(root, exe, manifest, &recorded_version(&manifest.version))
}

/// A development build brings the shared components it uses (`Shared\ffmpeg` of the tree it was built from) to where
/// the launcher installs them, as an installed app has them; the tree may lie on a slow disk. Only what changed is copied.
#[cfg(feature = "dev")]
fn bring_components(root: &Path, manifest: &Manifest) -> io::Result<()> {
    let Some(tree) = super::config::dev_tree() else { return Ok(()) };
    for id in &manifest.components {
        let (from, to) = (tree.join("Shared").join(id), root.join("Shared").join(id));
        if !from.is_dir() {
            continue;
        }
        // The programs and the license; not the headers and libraries for building.
        let bin = if from.join("bin").is_dir() { "bin" } else { "" };
        fs::create_dir_all(to.join(bin))?;
        let mut fresh = false;
        for entry in fs::read_dir(&from)?.chain(fs::read_dir(from.join(bin))?).filter_map(Result::ok) {
            let source = entry.path();
            let (Ok(meta), Ok(relative)) = (entry.metadata(), source.strip_prefix(&from)) else { continue };
            let target = to.join(relative);
            let same = fs::metadata(&target).is_ok_and(|old| old.len() == meta.len() && old.modified().ok() >= meta.modified().ok());
            if meta.is_file() && !same {
                fs::copy(&source, &target)?;
                fresh |= target.extension().is_some_and(|extension| extension == "exe" || extension == "dll");
            }
        }
        // The launcher removes the component with its last app.
        files::atomic_write(&to.join(".silentium-component"), id.as_bytes())?;
        if fresh {
            // FFmpeg's programs (each ends at once after its version).
            for entry in fs::read_dir(to.join(bin))?.filter_map(Result::ok).filter(|entry| entry.path().extension().is_some_and(|e| e == "exe")) {
                warm_up(&entry.path(), "-version");
            }
        }
    }
    Ok(())
}

/// Starts a program that ends at once. Windows checks a new exe before its first start, for seconds: let that pass now
/// and not when the user opens the app.
pub fn warm_up(exe: &Path, argument: &str) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let quiet = std::process::Stdio::null;
    let _ = Command::new(exe).arg(argument).stdin(quiet()).stdout(quiet()).stderr(quiet()).creation_flags(CREATE_NO_WINDOW).status();
}

/// Puts the running exe in its place and records it. Returns the installed exe.
pub fn install(manifest: &Manifest, text: &str) -> io::Result<PathBuf> {
    let root = root()?;
    let current = std::env::current_exe()?;
    let folder = root.join(&manifest.name);
    fs::create_dir_all(&folder)?;
    let _lock = lock(&root)?;
    let target = folder.join(&manifest.exe);
    place(&current, &target)?;
    for file in companions(&current) {
        if let Some(name) = file.file_name() {
            let _ = fs::copy(&file, folder.join(name));
        }
    }
    files::atomic_write(&folder.join("silentium.toml"), text.as_bytes())?;
    #[cfg(feature = "dev")]
    bring_components(&root, manifest)?;
    warm_up(&target, "--warm-up");
    if manifest.id == LAUNCHER {
        // The launcher's service copy (see the launcher's `install::place_service_copy`): no line of its own in
        // «Приложения» — it goes with the last app.
        files::atomic_write(&folder.join("version.txt"), manifest.version.as_bytes())?;
        registration::shortcut(&manifest.name, &target)?;
        return Ok(target);
    }
    let mut installed = records(&root)?;
    record(&mut installed, manifest, Path::new(&manifest.name).join(&manifest.exe));
    write_records(&root, &installed)?;
    registration::register(&root, manifest, &recorded_version(&manifest.version))?;
    Ok(target)
}

/// The version as `installed.toml` keeps it: always with the stage.
pub fn recorded_version(text: &str) -> String {
    match version(text) {
        Some((_, stage)) if !text.contains('-') => format!("{text}-{}", stage.label().to_ascii_lowercase()),
        _ => text.to_string(),
    }
}

/// Writes down that the app stands at `exe`; what the user chose about its formats before stays.
pub fn record(installed: &mut InstalledApps, manifest: &Manifest, exe: PathBuf) {
    let app = InstalledApp { version: recorded_version(&manifest.version), exe, provides: manifest.provides.clone(), ..Default::default() };
    let app = app.with_choice_of(installed.get(&manifest.id));
    installed.insert(manifest.id.clone(), app);
}

pub fn records(root: &Path) -> io::Result<InstalledApps> {
    match apps::installed(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(InstalledApps::new()),
        result => result,
    }
}

pub fn write_records(root: &Path, records: &InstalledApps) -> io::Result<()> {
    let data = toml::to_string(records).map_err(io::Error::other)?;
    files::atomic_write(&root.join("installed.toml"), data.as_bytes())
}

/// The lock the launcher's installs take too: one install at a time. Waits a few seconds for another one.
pub fn lock(root: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(root)?;
    let path = root.join(".install.lock");
    const IN_USE: i32 = 32;
    let mut tries = 0;
    loop {
        match OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(&path) {
            Ok(file) => return Ok(file),
            Err(error) if error.raw_os_error() == Some(IN_USE) && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(error),
        }
    }
}

fn uninstall_self(manifest: &Manifest) -> io::Result<()> {
    let root = root()?;
    let current = std::env::current_exe()?;
    let folder = root.join(&manifest.name);
    let own_folder = same(&current, &folder.join(&manifest.exe));
    {
        let _lock = lock(&root)?;
        let mut installed = records(&root)?;
        installed.remove(&manifest.id);
        write_records(&root, &installed)?;
    }
    let _ = registration::unregister(manifest);
    if own_folder {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // The folder is free once this process has ended; settings in %APPDATA% stay.
        let line = format!(r#"/d /s /c "ping -n 3 127.0.0.1 >nul & rd /s /q "{}"""#, folder.display());
        Command::new("cmd").raw_arg(line).creation_flags(CREATE_NO_WINDOW).spawn()?;
    }
    Ok(())
}

/// The exe is where it belongs: its folder of the root, or the place the user chose in the launcher.
fn placed(root: &Path, manifest: &Manifest, current: &Path) -> bool {
    if same(current, &root.join(&manifest.name).join(&manifest.exe)) {
        return true;
    }
    records(root).is_ok_and(|records| records.get(&manifest.id).is_some_and(|app| app.exe.is_absolute() && same(current, &app.exe)))
}

/// A build in the tree it was made in (`_<App>\build\release\<app>.exe` next to `_<App>\public\Cargo.toml`) runs
/// where it is: that is the owner testing a normal build.
fn in_source_tree(exe: &Path) -> bool {
    exe.parent().and_then(Path::parent).and_then(Path::parent).is_some_and(|app| app.join(r"public\Cargo.toml").is_file())
}

/// The same path as written: enough for the exe's own place, and no disk is asked.
fn same_name(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

fn same(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Copies the exe over its installed copy. A running copy can't be overwritten but can be renamed: it is put aside and
/// removed at its next start.
fn place(current: &Path, target: &Path) -> io::Result<()> {
    if same(current, target) {
        return Ok(());
    }
    match fs::copy(current, target) {
        Ok(_) => Ok(()),
        Err(_) if target.is_file() => {
            // Several windows may still run the versions before.
            let old = asides(target).find(|old| !old.exists() || fs::remove_file(old).is_ok()).ok_or_else(|| io::Error::other("Закройте приложение"))?;
            fs::rename(target, &old)?;
            fs::copy(current, target).map(drop).inspect_err(|_| {
                let _ = fs::rename(&old, target);
            })
        }
        Err(error) => Err(error),
    }
}

fn asides(exe: &Path) -> impl Iterator<Item = PathBuf> {
    let exe = exe.to_path_buf();
    (0..20).map(move |index| exe.with_extension(if index == 0 { "old.exe".into() } else { format!("old{index}.exe") }))
}

/// Files that go with the exe: the libraries next to a development build (Cinemora's FFmpeg); a release is unpacked with
/// its `silentium.toml`, and then its whole folder goes.
fn companions(current: &Path) -> Vec<PathBuf> {
    let Some(folder) = current.parent() else { return Vec::new() };
    let package = !cfg!(feature = "dev") && folder.join("silentium.toml").is_file();
    let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
    entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file() && path != current)
        .filter(|path| {
            let extension = path.extension().and_then(|ext| ext.to_str()).map(str::to_ascii_lowercase);
            if package { extension.as_deref() != Some("toml") } else { extension.as_deref() == Some("dll") }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_get_a_stage() {
        assert_eq!(recorded_version("1.0.0"), "1.0.0-rubedo");
        assert_eq!(recorded_version("0.1.0"), "0.1.0-nigredo");
        assert_eq!(recorded_version("0.1.0-albedo"), "0.1.0-albedo");
    }
}
