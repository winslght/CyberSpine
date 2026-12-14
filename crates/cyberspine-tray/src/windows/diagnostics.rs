use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
    time::{SystemTime, UNIX_EPOCH},
};

use windows_sys::{
    Win32::{
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT},
        System::Com::CoTaskMemFree,
        UI::{
            Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
            WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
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
    let root = local_app_data()?.join("CyberSpine");
    create_local_dir(&root)?;
    let logs = root.join("logs");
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
