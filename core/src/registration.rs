//! An app in Windows: its line in «Приложения» (removed by the launcher's service copy, `--uninstall <id>`, or — with no
//! launcher installed — by the app itself, `--uninstall-self`), its Start menu shortcut and the files it offers to open.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_NONE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW,
    RRF_RT_REG_SZ, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SHGetKnownFolderPath, ShellExecuteW,
    ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, Interface, PCWSTR, w};

use super::manifest::{Manifest, extensions};

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const REGISTERED: &str = r"Software\RegisteredApplications";

fn app_key(id: &str) -> String {
    format!("Silentium.{id}")
}

/// The files the app opens as the user left them: those it offers itself for, and those it only stands in «Открыть с
/// помощью» of. A mere offer to be the default makes Windows ask again which program runs a `.bat`.
fn formats(root: &Path, manifest: &Manifest) -> (Vec<String>, Vec<String>) {
    let off = super::apps::installed(root).ok().and_then(|mut apps| apps.remove(&manifest.id)).map(|app| app.formats_off).unwrap_or_default();
    (extensions(&manifest.file_types, true, &off), extensions(&manifest.file_types, false, &off))
}

/// What was written, to tell when the lists have changed.
fn signature((offered, others): &(Vec<String>, Vec<String>)) -> String {
    format!("{} | {}", offered.join(" "), others.join(" "))
}

/// The app in its folder of the install root: `<root>\<Name>\<id>.exe`.
pub fn register(root: &Path, manifest: &Manifest, version: &str) -> io::Result<()> {
    register_at(root, &root.join(&manifest.name).join(&manifest.exe), manifest, version)
}

/// The app at `exe`: in its folder of the root or where the user pointed the launcher to.
pub fn register_at(root: &Path, exe: &Path, manifest: &Manifest, version: &str) -> io::Result<()> {
    let name = &manifest.name;
    let launcher = root.join("Silentium").join("silentium.exe");
    let id = app_key(&manifest.id);
    let uninstall = Key::create(&format!(r"{UNINSTALL}\{id}"))?;
    uninstall.text("DisplayName", name)?;
    uninstall.text("DisplayVersion", version)?;
    uninstall.text("DisplayIcon", &exe.to_string_lossy())?;
    uninstall.text("Publisher", "NeePukai")?;
    uninstall.text("InstallLocation", &exe.parent().unwrap_or(root).to_string_lossy())?;
    let command = if launcher.is_file() && manifest.id != "silentium" {
        format!(r#""{}" --uninstall {}"#, launcher.display(), manifest.id)
    } else {
        format!(r#""{}" --uninstall-self"#, exe.display())
    };
    uninstall.text("UninstallString", &command)?;
    uninstall.dword("NoModify", 1)?;
    uninstall.dword("NoRepair", 1)?;
    shortcut(name, exe)?;
    if manifest.file_types.is_empty() {
        return Ok(());
    }

    let formats = formats(root, manifest);
    let prog = format!(r"Software\Classes\{id}");
    let own = format!(r"Software\Classes\Applications\{}", manifest.exe);
    let capabilities = format!(r"Software\Silentium\{}\Capabilities", manifest.id);
    // Of the formats of before, only those of now stay.
    remove_tree(&capabilities)?;
    remove_tree(&format!(r"{own}\SupportedTypes"))?;
    for ext in manifest.file_types.iter().flat_map(|group| &group.extensions).filter(|ext| !formats.0.contains(&ext.to_ascii_lowercase())) {
        remove_value(&format!(r"Software\Classes\.{}\OpenWithProgids", ext.to_ascii_lowercase()), &id)?;
    }
    Key::create(&prog)?.text("", name)?;
    Key::create(&format!(r"{prog}\DefaultIcon"))?.text("", &exe.to_string_lossy())?;
    Key::create(&format!(r"{prog}\shell\open\command"))?.text("", &format!(r#""{}" "%1""#, exe.display()))?;
    let caps = Key::create(&capabilities)?;
    caps.text("ApplicationName", name)?;
    caps.text("ApplicationDescription", name)?;
    caps.text("ApplicationIcon", &exe.to_string_lossy())?;
    let associations = Key::create(&format!(r"{capabilities}\FileAssociations"))?;
    for ext in &formats.0 {
        associations.text(&format!(".{ext}"), &id)?;
        Key::create(&format!(r"Software\Classes\.{ext}\OpenWithProgids"))?.empty(&id)?;
    }
    Key::create(&own)?.text("FriendlyAppName", name)?;
    Key::create(&format!(r"{own}\shell\open\command"))?.text("", &format!(r#""{}" "%1""#, exe.display()))?;
    // An app without the list stands in «Открыть с помощью» of every file there is.
    let supported = Key::create(&format!(r"{own}\SupportedTypes"))?;
    for ext in formats.1.iter().chain(&formats.0) {
        supported.text(&format!(".{ext}"), "")?;
    }
    if formats.0.is_empty() {
        remove_value(REGISTERED, &id)?;
    } else {
        Key::create(REGISTERED)?.text(&id, &capabilities)?;
    }
    Key::create(&format!(r"Software\Silentium\{}", manifest.id))?.text("Formats", &signature(&formats))?;
    notify_shell();
    Ok(())
}

/// Whether Windows has the app's records and they are of this exe and all its formats.
pub fn registered(root: &Path, manifest: &Manifest, exe: &Path) -> bool {
    let id = app_key(&manifest.id);
    let place = exe.to_string_lossy();
    let uninstall = format!(r"{UNINSTALL}\{id}");
    let version = super::install_self::recorded_version(&manifest.version);
    if value(&uninstall, "DisplayIcon").as_deref() != Some(&*place) || value(&uninstall, "DisplayVersion").as_deref() != Some(&*version) {
        return false;
    }
    if manifest.file_types.is_empty() {
        return true;
    }
    let formats = formats(root, manifest);
    let associations = format!(r"Software\Silentium\{}\Capabilities\FileAssociations", manifest.id);
    value(&format!(r"Software\Classes\{id}\DefaultIcon"), "").as_deref() == Some(&*place)
        && value(&format!(r"Software\Silentium\{}", manifest.id), "Formats").as_deref() == Some(&*signature(&formats))
        && (formats.0.is_empty() || value(REGISTERED, &id).is_some())
        && formats.0.iter().all(|ext| value(&associations, &format!(".{ext}")).as_deref() == Some(&*id))
}

fn value(path: &str, name: &str) -> Option<String> {
    let mut buffer = [0u16; 4096];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: the buffer and its size in bytes live throughout the call.
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(path), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut size))
    };
    status.is_ok().then(|| String::from_utf16_lossy(&buffer[..(size as usize / 2).saturating_sub(1)]))
}

pub fn unregister(manifest: &Manifest) -> io::Result<()> {
    let id = app_key(&manifest.id);
    let mut failures = Vec::new();
    for ext in manifest.file_types.iter().flat_map(|group| &group.extensions) {
        let key = format!(r"Software\Classes\.{}\OpenWithProgids", ext.to_ascii_lowercase());
        if let Err(error) = remove_value(&key, &id) {
            failures.push(error);
        }
    }
    if let Err(error) = remove_value(REGISTERED, &id) {
        failures.push(error);
    }
    for key in [
        format!(r"{UNINSTALL}\{id}"),
        format!(r"Software\Classes\{id}"),
        format!(r"Software\Classes\Applications\{}", manifest.exe),
        format!(r"Software\Silentium\{}", manifest.id),
    ] {
        if let Err(error) = remove_tree(&key) {
            failures.push(error);
        }
    }
    if let Ok(path) = shortcut_path(&manifest.name) {
        if let Err(error) = std::fs::remove_file(&path)
            && error.kind() != io::ErrorKind::NotFound
        {
            failures.push(error);
        }
        // The «Silentium» folder of the Start menu goes with its last shortcut (a folder with others stays).
        if let Some(folder) = path.parent() {
            let _ = std::fs::remove_dir(folder);
        }
    }
    notify_shell();
    if let Some(error) = failures.into_iter().next() { Err(error) } else { Ok(()) }
}

// ---- Following the updates (the launcher) ----

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "Silentium";
/// What Windows calls the sender of our notifications, and the address a click on one opens.
pub const NOTIFIER: &str = "NeePukai.Silentium";
pub const PROTOCOL: &str = "silentium";

/// Whether the launcher looks for updates when Windows starts.
pub fn follows_updates() -> bool {
    value(RUN, RUN_NAME).is_some()
}

/// `exe`: the launcher's service copy, started once with every start of Windows; `icon`: a picture for the
/// notifications.
pub fn follow_updates(exe: &Path, icon: &Path) -> io::Result<()> {
    let sender = Key::create(&format!(r"Software\Classes\AppUserModelId\{NOTIFIER}"))?;
    sender.text("DisplayName", "Silentium")?;
    sender.text("IconUri", &icon.to_string_lossy())?;
    let protocol = Key::create(&format!(r"Software\Classes\{PROTOCOL}"))?;
    protocol.text("", "Silentium")?;
    protocol.text("URL Protocol", "")?;
    Key::create(&format!(r"Software\Classes\{PROTOCOL}\shell\open\command"))?.text("", &format!(r#""{}""#, exe.display()))?;
    Key::create(RUN)?.text(RUN_NAME, &format!(r#""{}" --check-updates"#, exe.display()))
}

pub fn unfollow_updates() -> io::Result<()> {
    remove_value(RUN, RUN_NAME)?;
    remove_tree(&format!(r"Software\Classes\AppUserModelId\{NOTIFIER}"))?;
    remove_tree(&format!(r"Software\Classes\{PROTOCOL}"))
}

pub fn default_settings(id: &str) -> io::Result<()> {
    let address = if super::window::system_rounds_corners() {
        format!("ms-settings:defaultapps?registeredAppUser={}", app_key(id))
    } else {
        "ms-settings:defaultapps".to_string()
    };
    // SAFETY: the URI contains only the validated application identifier and lives throughout the call.
    let result = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(address), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(io::Error::other("Не удалось открыть «Приложения по умолчанию»"))
    }
}

fn notify_shell() {
    // SAFETY: this notification requires no item pointers.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

fn shortcut_path(name: &str) -> io::Result<PathBuf> {
    // SAFETY: the shell returns a UTF-16 allocation, converted and freed in the same scope.
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None).map_err(io::Error::other)?;
        let base = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(base.join("Silentium").join(format!("{name}.lnk")))
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balanced by successful initialization on this same thread.
        unsafe { CoUninitialize() };
    }
}

pub fn shortcut(name: &str, exe: &Path) -> io::Result<()> {
    let destination = shortcut_path(name)?;
    let parent = destination.parent().ok_or_else(|| io::Error::other("Нет папки меню «Пуск»"))?;
    std::fs::create_dir_all(parent)?;
    let workdir = exe.parent().ok_or_else(|| io::Error::other("У приложения нет папки"))?;
    let create = || -> windows::core::Result<()> {
        // SAFETY: all shell objects are created and released inside a single COM apartment.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _apartment = Apartment;
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell.SetPath(&HSTRING::from(exe.as_os_str()))?;
            shell.SetWorkingDirectory(&HSTRING::from(workdir.as_os_str()))?;
            let persist: IPersistFile = shell.cast()?;
            persist.Save(&HSTRING::from(destination.as_os_str()), true)
        }
    };
    create().map_err(io::Error::other)
}

struct Key(HKEY);

impl Key {
    fn create(path: &str) -> io::Result<Self> {
        let mut key = HKEY::default();
        // SAFETY: the subkey is a terminated local string and key is the result handle.
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(path),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
        }
        .ok()
        .map_err(io::Error::other)?;
        Ok(Self(key))
    }

    fn text(&self, name: &str, value: &str) -> io::Result<()> {
        let data: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        // SAFETY: this key is open and data is a terminated UTF-16 string represented as bytes.
        unsafe { RegSetValueExW(self.0, &HSTRING::from(name), None, REG_SZ, Some(&data)) }.ok().map_err(io::Error::other)
    }

    fn dword(&self, name: &str, value: u32) -> io::Result<()> {
        // SAFETY: this key is open and data is the four bytes of a REG_DWORD.
        unsafe { RegSetValueExW(self.0, &HSTRING::from(name), None, REG_DWORD, Some(&value.to_le_bytes())) }.ok().map_err(io::Error::other)
    }

    fn empty(&self, name: &str) -> io::Result<()> {
        // SAFETY: this key is open and an OpenWithProgids value has no associated data.
        unsafe { RegSetValueExW(self.0, &HSTRING::from(name), None, REG_NONE, None) }.ok().map_err(io::Error::other)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns the key returned by create or open.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn remove_tree(path: &str) -> io::Result<()> {
    // SAFETY: the caller passes a Silentium registry key derived from a validated identifier.
    let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(path)) };
    if status == ERROR_FILE_NOT_FOUND { Ok(()) } else { status.ok().map_err(io::Error::other) }
}

fn remove_value(path: &str, name: &str) -> io::Result<()> {
    let mut handle = HKEY::default();
    // SAFETY: the returned handle is immediately transferred to Key on success.
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, KEY_SET_VALUE, &mut handle) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    status.ok().map_err(io::Error::other)?;
    let key = Key(handle);
    // SAFETY: key is live and name uniquely identifies the Silentium value.
    let status = unsafe { RegDeleteValueW(key.0, &HSTRING::from(name)) };
    if status == ERROR_FILE_NOT_FOUND { Ok(()) } else { status.ok().map_err(io::Error::other) }
}
