//! Explicit workspace mappings shared by the launcher and the WinUI settings bridge.
use super::workspace::{IdentityError, WorkspaceIdentity};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File, Metadata, OpenOptions, TryLockError},
    io::{self, Read, Write},
    path::Path,
};

pub const FILE_NAME: &str = "workspace-registrations.json";
pub const MAX_BYTES: usize = 16 * 1024;
const VERSION: u32 = 1;
const LOCK_FILE: &str = "workspace-registrations.lock";
const STAGING_FILE: &str = "workspace-registrations.json.new";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub app: String,
    pub path: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Registrations {
    version: u32,
    pub entries: Vec<Registration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unreadable,
    InvalidFile,
    InvalidApp,
    InvalidPath,
    MissingDirectory,
    DirectoryUnavailable,
    WriteFailed,
    Busy,
    Full,
}

impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Self::Unreadable => "无法读取工作区登记文件，请检查文件的访问权限。",
            Self::InvalidFile => "工作区登记文件格式有误或版本不受支持，原文件已保留。",
            Self::InvalidApp => "请输入应用的 .exe 文件名，例如 Code.exe。",
            Self::InvalidPath => "请输入文件夹的完整路径，例如 C:\\项目。",
            Self::MissingDirectory => "找不到这个文件夹，请检查路径。",
            Self::DirectoryUnavailable => "无法确认这个文件夹，请检查访问权限或换一个文件夹。",
            Self::WriteFailed => "无法保存工作区登记，请检查文件的访问权限。",
            Self::Busy => "工作区登记正在保存，请稍后再试。",
            Self::Full => "工作区登记文件已达大小上限，请缩短文件夹路径或减少登记。",
        }
    }
}

impl Registration {
    fn check_fields(&self) -> Result<(), Error> {
        if !valid_app(&self.app)
            || self
                .app
                .chars()
                .any(|c| matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        {
            return Err(Error::InvalidApp);
        }
        if !Path::new(&self.path).is_absolute() || self.path.chars().any(char::is_control) {
            return Err(Error::InvalidPath);
        }
        Ok(())
    }
}

impl Registrations {
    pub fn load(root: &Path) -> Result<Option<Self>, Error> {
        match fs::symlink_metadata(root) {
            Ok(meta) if meta.is_dir() && !is_reparse_point(&meta) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(Error::Unreadable),
        }
        let Some(file) = open_existing(&root.join(FILE_NAME)).map_err(|_| Error::Unreadable)?
        else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Unreadable)?;
        if bytes.len() > MAX_BYTES {
            return Err(Error::InvalidFile);
        }
        let saved: Self = serde_json::from_slice(&bytes).map_err(|_| Error::InvalidFile)?;
        let mut apps = HashSet::new();
        if saved.version != VERSION
            || saved.entries.iter().any(|entry| {
                entry.check_fields().is_err() || !apps.insert(entry.app.to_ascii_lowercase())
            })
        {
            return Err(Error::InvalidFile);
        }
        Ok(Some(saved))
    }

    pub fn save(root: &Path, entry: Registration) -> Result<(), Error> {
        entry.check_fields()?;
        WorkspaceIdentity::read(Path::new(&entry.path)).map_err(|error| match error {
            IdentityError::InvalidDirectory => Error::InvalidPath,
            IdentityError::Missing => Error::MissingDirectory,
            IdentityError::Unavailable | IdentityError::Changed => Error::DirectoryUnavailable,
        })?;

        let meta = fs::symlink_metadata(root).map_err(|_| Error::WriteFailed)?;
        if !meta.is_dir() || is_reparse_point(&meta) {
            return Err(Error::WriteFailed);
        }
        let _lock = lock(&root.join(LOCK_FILE))?;
        let mut saved = Self::load(root)?.unwrap_or(Self {
            version: VERSION,
            entries: Vec::new(),
        });
        if let Some(previous) = saved
            .entries
            .iter_mut()
            .find(|previous| previous.app.eq_ignore_ascii_case(&entry.app))
        {
            *previous = entry;
        } else {
            saved.entries.push(entry);
        }
        let mut bytes = serde_json::to_vec_pretty(&saved).map_err(|_| Error::WriteFailed)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_BYTES {
            return Err(Error::Full);
        }
        replace(&root.join(FILE_NAME), &root.join(STAGING_FILE), &bytes)
            .map_err(|_| Error::WriteFailed)
    }
}

pub(super) fn open_existing(path: &Path) -> io::Result<Option<File>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !is_reparse_point(&meta) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
        Err(error) => return Err(error),
    }
    let file = file_options().read(true).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || is_reparse_point(&meta) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(Some(file))
}

pub(super) fn lock(path: &Path) -> Result<File, Error> {
    let file = file_options()
        .read(true)
        .write(true)
        .create(true)
        .open(path)
        .map_err(|_| Error::WriteFailed)?;
    let meta = file.metadata().map_err(|_| Error::WriteFailed)?;
    if !meta.is_file() || is_reparse_point(&meta) {
        return Err(Error::WriteFailed);
    }
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => Error::Busy,
        TryLockError::Error(_) => Error::WriteFailed,
    })?;
    Ok(file)
}

pub(super) fn replace(path: &Path, staging: &Path, bytes: &[u8]) -> io::Result<()> {
    // Only the writer holding the lock can clear staging left by an interrupted save.
    match fs::remove_file(staging) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut file = file_options().write(true).create_new(true).open(staging)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(staging, path));
    if result.is_err() {
        let _ = fs::remove_file(staging);
    }
    result
}

fn file_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

pub(super) fn is_reparse_point(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub fn valid_app(app: &str) -> bool {
    app.len() <= 128
        && app.len() > 4
        && app.to_ascii_lowercase().ends_with(".exe")
        && app == app.trim()
        && !app.contains(['\\', '/', ':', '<', '>', '"', '|', '?', '*'])
        && !app.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "cyberspine-workspace-registrations-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn entry(&self, app: &str, folder: &str) -> Registration {
            Registration {
                app: app.into(),
                path: self.0.join(folder).to_str().unwrap().into(),
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn creates_and_updates_version_one_mappings_without_extra_fields() {
        let root = Scratch::new();
        assert!(Registrations::load(&root.0).unwrap().is_none());
        fs::create_dir(root.0.join("中文 项目")).unwrap();
        fs::create_dir(root.0.join("second")).unwrap();

        Registrations::save(&root.0, root.entry("Code.exe", "中文 项目")).unwrap();
        Registrations::save(&root.0, root.entry("Paint.exe", "中文 项目")).unwrap();
        Registrations::save(&root.0, root.entry("CODE.exe", "second")).unwrap();

        let saved = Registrations::load(&root.0).unwrap().unwrap();
        let on_disk: serde_json::Value =
            serde_json::from_slice(&fs::read(root.0.join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(
            on_disk,
            serde_json::json!({
                "version": 1,
                "entries": [
                    {"app": "CODE.exe", "path": root.0.join("second")},
                    {"app": "Paint.exe", "path": root.0.join("中文 项目")}
                ]
            })
        );
        assert_eq!(saved.entries.len(), 2);
    }

    #[test]
    fn refuses_invalid_registration_and_preserves_previous_file() {
        let root = Scratch::new();
        Registrations::save(&root.0, root.entry("Code.exe", "")).unwrap();
        let file = root.0.join(FILE_NAME);
        let previous = fs::read(&file).unwrap();
        fs::write(root.0.join("file.txt"), b"unrelated").unwrap();
        for (entry, expected) in [
            (root.entry("editor", ""), Error::InvalidApp),
            (root.entry("Editor.exe", "missing"), Error::MissingDirectory),
            (root.entry("Editor.exe", "file.txt"), Error::InvalidPath),
            (
                Registration {
                    app: "Editor.exe".into(),
                    path: "relative".into(),
                },
                Error::InvalidPath,
            ),
        ] {
            assert_eq!(Registrations::save(&root.0, entry), Err(expected));
            assert_eq!(fs::read(&file).unwrap(), previous);
        }
    }

    #[test]
    fn malformed_unsupported_and_duplicate_data_are_never_replaced() {
        let root = Scratch::new();
        let file = root.0.join(FILE_NAME);
        let duplicate = serde_json::to_vec(&serde_json::json!({
            "version": 1, "entries": [root.entry("Code.exe", ""), root.entry("CODE.exe", "")]
        }))
        .unwrap();
        let oversized = vec![b' '; MAX_BYTES + 1];
        for bad in [
            b"{".as_slice(),
            br#"{"version":2,"entries":[]}"#,
            &duplicate,
            &oversized,
        ] {
            fs::write(&file, bad).unwrap();
            assert_eq!(
                Registrations::load(&root.0).unwrap_err(),
                Error::InvalidFile
            );
            assert_eq!(
                Registrations::save(&root.0, root.entry("editor.exe", "")),
                Err(Error::InvalidFile)
            );
            assert_eq!(fs::read(&file).unwrap(), bad);
        }
    }

    #[test]
    fn avoids_lost_updates_and_recovers_from_staging_left_by_a_previous_process() {
        let root = Scratch::new();
        let held = lock(&root.0.join(LOCK_FILE)).unwrap();
        let staging = root.0.join(STAGING_FILE);
        fs::write(&staging, b"partial").unwrap();
        assert_eq!(
            Registrations::save(&root.0, root.entry("Editor.exe", "")),
            Err(Error::Busy)
        );
        assert_eq!(fs::read(&staging).unwrap(), b"partial");
        drop(held);
        Registrations::save(&root.0, root.entry("Editor.exe", "")).unwrap();
        assert!(!staging.exists());
        assert_eq!(
            Registrations::load(&root.0).unwrap().unwrap().entries[0].app,
            "Editor.exe"
        );
    }
}
