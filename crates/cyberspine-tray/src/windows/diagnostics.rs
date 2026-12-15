use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
    time::{SystemTime, UNIX_EPOCH},
};

use windows_sys::{
    Win32::{
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
            GetFileInformationByHandle,
        },
        System::Com::CoTaskMemFree,
        UI::{
            Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, ShellExecuteW},
            WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL},
        },
    },
    w,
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
        base.ok_or(io::ErrorKind::NotFound)?
    };
    if !base.is_absolute()
        || !matches!(base.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(base)
}

pub(super) const RESIDENT_LOG: &str = "resident.log";

fn log_paths() -> io::Result<(PathBuf, PathBuf)> {
    let root = local_app_data()?.join("CyberSpine");
    let logs = root.join("logs");
    Ok((root, logs))
}

fn create_local_dir(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

pub(super) fn open(name: &str) -> io::Result<File> {
    let (root, logs) = log_paths()?;
    create_local_dir(&root)?;
    create_local_dir(&logs)?;
    let log = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(logs.join(name))?;
    if log.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(log)
}

// Keep both directories open without delete sharing until the fixed file is
// opened. This prevents a directory swap between validation and the open.
fn pin_directory(path: &Path) -> io::Result<File> {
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

pub(super) fn open_resident_log() -> io::Result<File> {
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

pub(super) fn open_log_directory() -> io::Result<()> {
    let (root, logs) = log_paths()?;
    let _root = pin_directory(&root)?;
    let _logs = pin_directory(&logs)?;
    let path: Vec<_> = logs.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the operation and absolute directory are NUL-terminated.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            w!("open"),
            path.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err(io::Error::other("Windows could not open the log directory"));
    }
    Ok(())
}

fn append(mut log: &File, message: std::fmt::Arguments<'_>) -> io::Result<()> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    writeln!(log, "[{} UTC epoch] {message}", timestamp.as_secs())
}

pub(super) fn record(log: &File, message: std::fmt::Arguments<'_>) {
    let _ = append(log, message);
}

pub(super) fn fatal(message: &str) {
    let logged = open("tray.log").and_then(|log| append(&log, format_args!("Fatal: {message}")));
    let hint = if logged.is_ok() {
        r"日志 %LOCALAPPDATA%\CyberSpine\logs\tray.log"
    } else {
        "无法写入托盘日志"
    };
    let text: Vec<u16> = format!("CyberSpine 托盘启动或运行失败。{message}\n{hint}")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: both strings are NUL-terminated and live for the call.
    unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            w!("CyberSpine"),
            MB_OK | MB_ICONERROR,
        )
    };
}
