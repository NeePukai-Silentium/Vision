use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::core::HSTRING;

use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FileOpenDialog, FileSaveDialog,
    IFileDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: this is paired with a successful CoInitializeEx on the same thread.
        unsafe { CoUninitialize() };
    }
}

pub fn open(window: &slint::Window) -> windows::core::Result<Option<PathBuf>> {
    pick(Some(window), false, None)
}

/// The same for an app that has no window yet.
#[allow(dead_code)]
pub fn open_alone() -> windows::core::Result<Option<PathBuf>> {
    pick(None, false, None)
}

pub fn save(window: &slint::Window) -> windows::core::Result<Option<PathBuf>> {
    pick(Some(window), true, None)
}

/// «Save as» with a suggested file: the dialog opens in its folder with its name typed in, and a name typed
/// without an extension gets the suggested one.
pub fn save_as(window: &slint::Window, suggested: &Path) -> windows::core::Result<Option<PathBuf>> {
    pick(Some(window), true, Some(suggested))
}

fn pick(window: Option<&slint::Window>, save: bool, suggested: Option<&Path>) -> windows::core::Result<Option<PathBuf>> {
    let owner = window.and_then(super::window::hwnd).unwrap_or_default();
    // SAFETY: the dialog and its result stay in the current COM apartment; the path returned by the shell is freed.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let class = if save { &FileSaveDialog } else { &FileOpenDialog };
        let dialog: IFileDialog = CoCreateInstance(class, None, CLSCTX_INPROC_SERVER)?;
        let options = FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | FOS_PATHMUSTEXIST;
        dialog.SetOptions(dialog.GetOptions()? | options | if save { FOS_OVERWRITEPROMPT } else { FOS_FILEMUSTEXIST })?;
        if let Some(suggested) = suggested {
            if let Some(folder) = suggested.parent().filter(|folder| folder.is_dir())
                && let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(folder.as_os_str()), None)
            {
                let _ = dialog.SetFolder(&item);
            }
            if let Some(name) = suggested.file_name() {
                dialog.SetFileName(&HSTRING::from(name))?;
            }
            if let Some(extension) = suggested.extension() {
                dialog.SetDefaultExtension(&HSTRING::from(extension))?;
            }
        }
        match dialog.Show(Some(owner)) {
            Ok(()) => {}
            Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
            Err(error) => return Err(error),
        }
        let item: IShellItem = dialog.GetResult()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.0.cast()));
        Ok(Some(path))
    }
}
