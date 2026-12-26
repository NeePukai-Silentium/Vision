use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    ExtendedFileIdType, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_128, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_ID_INFO,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, OpenFileById, VOLUME_NAME_DOS,
};
use windows::core::PCWSTR;

use crate::silentium::files;

#[derive(Clone, Debug)]
pub struct FolderId {
    pub volume: String,
    pub volume_path: String,
    pub id: [u8; 24],
}

fn open(path: &Path) -> Option<File> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
        .ok()
}

fn info(file: &File) -> Option<[u8; 24]> {
    let mut ff = FILE_ID_INFO::default();
    // SAFETY: this is an owned Windows file handle and FileIdInfo writes exactly one FILE_ID_INFO.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileIdInfo,
            (&mut ff as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .ok()?;
    let mut id = [0; 24];
    id[..8].copy_from_slice(&ff.VolumeSerialNumber.to_le_bytes());
    id[8..].copy_from_slice(&ff.FileId.Identifier);
    Some(id)
}

pub fn identify_file(path: &Path) -> Option<[u8; 24]> {
    info(&open(path)?)
}

fn decoded(buffer: &[u16]) -> String {
    String::from_utf16_lossy(buffer.split(|&unit| unit == 0).next().unwrap_or_default())
}

fn volume_name(root: &Path) -> Option<String> {
    let name = files::wide(root);
    let mut guid = [0u16; 64];
    // SAFETY: name is terminated, and guid is an adequately sized writable UTF-16 buffer.
    unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(name.as_ptr()), &mut guid) }.ok()?;
    Some(decoded(&guid))
}

pub fn identify_folder(path: &Path) -> Option<FolderId> {
    if !path.is_dir() {
        return None;
    }
    let file = open(path)?;
    let id = info(&file)?;
    let name = files::wide(path);
    let mut mount = vec![0u16; 32768];
    // SAFETY: name and mount are both live, with mount writable for the requested length.
    unsafe { GetVolumePathNameW(PCWSTR(name.as_ptr()), &mut mount) }.ok()?;
    let mount = PathBuf::from(decoded(&mount));
    let volume = volume_name(&mount)?;
    let volume_path = suffix(path, &mount)?.to_string_lossy().into_owned();
    Some(FolderId { volume, volume_path, id })
}

pub fn find_folder(stored: &FolderId, roots: &[PathBuf]) -> Option<PathBuf> {
    roots.iter().filter(|root| volume_name(root).is_some_and(|guid| guid.eq_ignore_ascii_case(&stored.volume))).find_map(|root| {
        let at_old_position = root.join(&stored.volume_path);
        if identify_folder(&at_old_position).is_some_and(|current| current.id == stored.id) {
            return Some(at_old_position);
        }
        let volume = open(root)?;
        let id = FILE_ID_DESCRIPTOR {
            dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: ExtendedFileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 { ExtendedFileId: FILE_ID_128 { Identifier: stored.id[8..].try_into().ok()? } },
        };
        // SAFETY: the volume hint and descriptor are valid for the call. The new handle is transferred to File.
        let folder = unsafe {
            let handle = OpenFileById(
                HANDLE(volume.as_raw_handle()),
                &id,
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                FILE_FLAG_BACKUP_SEMANTICS,
            )
            .ok()?;
            File::from_raw_handle(handle.0)
        };
        if info(&folder)? != stored.id || !folder.metadata().ok()?.is_dir() {
            return None;
        }
        let mut path = vec![0u16; 32768];
        // SAFETY: folder owns the handle, path is a sufficiently sized writable UTF-16 buffer.
        let length = unsafe { GetFinalPathNameByHandleW(HANDLE(folder.as_raw_handle()), &mut path, VOLUME_NAME_DOS) } as usize;
        if length == 0 || length >= path.len() {
            return None;
        }
        let path = decoded(&path[..length]);
        Some(PathBuf::from(path.strip_prefix(r"\\?\").unwrap_or(&path)))
    })
}

pub fn volume_present(stored: &FolderId, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| volume_name(root).is_some_and(|guid| guid.eq_ignore_ascii_case(&stored.volume)))
}

fn suffix(path: &Path, base: &Path) -> Option<PathBuf> {
    let mut remaining = path.components();
    for component in base.components() {
        let expected = component.as_os_str().to_string_lossy();
        let actual = remaining.next()?.as_os_str().to_string_lossy();
        if actual.to_lowercase() != expected.to_lowercase() {
            return None;
        }
    }
    Some(remaining.collect())
}

pub fn replace_prefix(path: &Path, previous: &Path, next: &Path) -> Option<PathBuf> {
    let suffix = suffix(path, previous)?;
    Some(if suffix.as_os_str().is_empty() { next.to_path_buf() } else { next.join(suffix) })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rebase_respects_component_boundaries_and_case() {
        assert_eq!(
            replace_prefix(Path::new(r"D:\ARTS\old\a.png"), Path::new("d:/Arts"), Path::new(r"E:\Арт")),
            Some(PathBuf::from(r"E:\Арт\old\a.png"))
        );
        assert!(replace_prefix(Path::new(r"D:\ARTS2\a.png"), Path::new(r"D:\ARTS"), Path::new(r"E:\Арт")).is_none());
    }
}
