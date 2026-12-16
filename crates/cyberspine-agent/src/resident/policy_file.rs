//! Resident-owned desktop policy snapshot. Read only under the writer lock so
//! migration and settings changes cannot replace an invalid or stale snapshot.

use super::Settings;
use super::workspace_registrations::{is_reparse_point, lock, open_existing, replace};
use std::{fs, io::Read, path::Path};

pub const FILE_NAME: &str = "policy-settings.conf";
const LOCK_NAME: &str = "policy-settings.lock";
const STAGING_NAME: &str = "policy-settings.conf.new";
const MAX_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Access,
    Format,
    Migration,
    Save,
}

impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Self::Access => "无法读取建议设置。原设置文件已保留，请检查本地设置目录的访问权限。",
            Self::Format => "建议设置文件格式有误或版本不受支持。原文件已保留，修复后请重启后台。",
            Self::Migration => "无法升级建议设置。原文件已保留，请检查目录权限后重启后台。",
            Self::Save => "无法保存建议设置。原设置文件已保留，请检查目录权限后重试。",
        }
    }
}

pub fn load(root: &Path) -> Result<Option<Settings>, Error> {
    check_root(root)?;
    let _lock = lock(&root.join(LOCK_NAME)).map_err(|_| Error::Access)?;
    let Some((settings, migrate)) = read(root)? else {
        return Ok(None);
    };
    if migrate {
        write(root, &settings).map_err(|_| Error::Migration)?;
    }
    Ok(Some(settings))
}

pub fn save_suggestions(root: &Path, enabled: bool) -> Result<(), Error> {
    check_root(root)?;
    let _lock = lock(&root.join(LOCK_NAME)).map_err(|_| Error::Save)?;
    let current = read(root)?.map_or_else(Settings::default, |(settings, _)| settings);
    let next = current
        .with_unlock_suggestion(enabled)
        .ok_or(Error::Format)?;
    write(root, &next).map_err(|_| Error::Save)
}

fn check_root(root: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.is_dir() && !is_reparse_point(&meta) => Ok(()),
        _ => Err(Error::Access),
    }
}

fn read(root: &Path) -> Result<Option<(Settings, bool)>, Error> {
    let Some(file) = open_existing(&root.join(FILE_NAME)).map_err(|_| Error::Access)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Access)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| Error::Format)?;
    Settings::read_desktop_file(text)
        .map(Some)
        .map_err(|_| Error::Format)
}

fn write(root: &Path, settings: &Settings) -> std::io::Result<()> {
    replace(
        &root.join(FILE_NAME),
        &root.join(STAGING_NAME),
        settings.export().as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_in_place_and_preserves_original_when_validation_or_replacement_fails() {
        let root =
            std::env::temp_dir().join(format!("cyberspine-policy-file-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(root);
        let root = &scratch.0;
        let path = root.join(FILE_NAME);
        assert_eq!(load(root), Ok(None));
        let v2 = Settings::default()
            .export()
            .replace("schema_version=3", "schema_version=2")
            .replace("unlock_suggestion=false\n", "")
            .replace("foreground_app=false", "foreground_app=true")
            .replace("quiet_start_minute=1320", "quiet_start_minute=1300");
        fs::write(&path, &v2).unwrap();
        fs::create_dir(root.join(STAGING_NAME)).unwrap();
        assert_eq!(load(root), Err(Error::Migration));
        assert_eq!(fs::read_to_string(&path).unwrap(), v2);
        fs::remove_dir(root.join(STAGING_NAME)).unwrap();
        let migrated = load(root).unwrap().unwrap();
        assert!(!migrated.unlock_suggestion_enabled());
        assert!(migrated.collects(cyberspine_policy::settings::Sensor::ForegroundApp));
        assert_eq!(migrated.quiet_hours().start_minute, 1300);
        assert_eq!(fs::read_to_string(&path).unwrap(), migrated.export());
        for enabled in [true, false] {
            save_suggestions(root, enabled).unwrap();
            assert_eq!(
                load(root).unwrap(),
                migrated.with_unlock_suggestion(enabled)
            );
        }

        for bad in [
            format!("{v2}unlock_suggestion=true\n"),
            v2.replace("limbs=false\n", ""),
            "schema_version=999\n".into(),
        ] {
            fs::write(&path, &bad).unwrap();
            assert_eq!(load(root), Err(Error::Format));
            assert_eq!(save_suggestions(root, true), Err(Error::Format));
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
    }
}
