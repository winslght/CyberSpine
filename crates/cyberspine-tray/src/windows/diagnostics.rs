use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    ptr::null_mut,
    time::{SystemTime, UNIX_EPOCH},
};

use windows_sys::{
    Win32::{
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT},
        UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
    },
    w,
};

pub(super) use crate::resident_log::RESIDENT_LOG;
use crate::resident_log::log_paths;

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
    show_window_error(&format!("CyberSpine 托盘启动或运行失败。{message}\n{hint}"));
}

pub(super) fn show_window_error(message: &str) {
    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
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
