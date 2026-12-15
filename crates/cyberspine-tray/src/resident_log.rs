//! Shared, read-only access to the tray-managed resident log.

use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
};

use windows_sys::Win32::{
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetFileInformationByHandle,
    },
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
};

fn local_app_data() -> io::Result<PathBuf> {
    let mut path = null_mut();
    // SAFETY: the GUID and out pointer are live, and a null token selects this user.
    let status = unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, null_mut(), &mut path) };
    // SAFETY: a successful non-null result is a NUL-terminated COM allocation.
    let base = unsafe {
        let base = (status >= 0 && !path.is_null()).then(|| {
            let mut len = 0;
            while *path.add(len) != 0 {
                len += 1;
            }
            PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(path, len)))
        });
        CoTaskMemFree(path.cast());
        base.ok_or_else(|| io::Error::other("Windows could not resolve LocalAppData"))?
    };
    if !base.is_absolute()
        || !matches!(base.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(base)
}

pub(crate) const RESIDENT_LOG: &str = "resident.log";

pub(crate) fn log_paths() -> io::Result<(PathBuf, PathBuf)> {
    let root = local_app_data()?.join("CyberSpine");
    let logs = root.join("logs");
    Ok((root, logs))
}

// Keep both directories open without delete sharing until the fixed file is
// opened. This prevents a directory swap between validation and the open.
pub(crate) fn pin_directory(path: &Path) -> io::Result<File> {
    let dir = OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = dir.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(dir)
}

/// Open the existing managed resident log without creating or modifying it.
pub fn open_resident_log() -> io::Result<File> {
    let (root, logs) = log_paths()?;
    let _root = pin_directory(&root)?;
    let _logs = pin_directory(&logs)?;
    let log = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(logs.join(RESIDENT_LOG))?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is live and the information structure is writable.
    if unsafe { GetFileInformationByHandle(log.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !log.metadata()?.is_file()
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.nNumberOfLinks != 1
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(log)
}
