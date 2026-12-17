//! Desktop preference only. The resident does not use it to make decisions yet.

use super::workspace_registrations::{is_reparse_point, lock, open_existing, replace};
use std::{fs, io, io::Read, path::Path};

const FILE: &str = "proactivity.conf";
const LOCK: &str = "proactivity.lock";
const STAGING: &str = "proactivity.conf.new";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Quiet,
    Active,
    Delegate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    Saved(Level),
    Missing,
    Invalid,
}

impl Reading {
    pub fn level(self) -> Level {
        match self {
            Self::Saved(level) => level,
            Self::Missing | Self::Invalid => Level::default(),
        }
    }
}

pub fn load(root: &Path) -> io::Result<Reading> {
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.is_dir() && !is_reparse_point(&meta) => {}
        Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Reading::Missing),
        Err(error) => return Err(error),
    }

    let Some(file) = open_existing(&root.join(FILE))? else {
        return Ok(Reading::Missing);
    };
    let mut contents = Vec::new();
    file.take(32).read_to_end(&mut contents)?;
    let level = match contents
        .strip_suffix(b"\r\n")
        .or_else(|| contents.strip_suffix(b"\n"))
        .unwrap_or(&contents)
    {
        b"quiet" => Level::Quiet,
        b"active" => Level::Active,
        b"delegate" => Level::Delegate,
        _ => return Ok(Reading::Invalid),
    };
    Ok(Reading::Saved(level))
}

/// Replace the local preference atomically and verify it from disk before releasing the lock.
pub fn save(root: &Path, level: Level) -> io::Result<Reading> {
    match fs::create_dir(root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let meta = fs::symlink_metadata(root)?;
    if !meta.is_dir() || is_reparse_point(&meta) {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    let _lock = lock(&root.join(LOCK))
        .map_err(|_| io::Error::other("preference writer lock unavailable"))?;
    let contents: &[u8] = match level {
        Level::Quiet => b"quiet\n",
        Level::Active => b"active\n",
        Level::Delegate => b"delegate\n",
    };
    replace(&root.join(FILE), &root.join(STAGING), contents)?;
    let reading = load(root)?;
    if reading != Reading::Saved(level) {
        return Err(io::Error::other("saved preference could not be verified"));
    }
    Ok(reading)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(case: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "cyberspine-proactivity-{case}-{}",
                std::process::id()
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn each_selection_survives_a_fresh_read() {
        let scratch = Scratch::new("roundtrip");
        let root = scratch.0.join("CyberSpine");
        assert_eq!(load(&root).unwrap(), Reading::Missing);
        assert_eq!(Reading::Missing.level(), Level::Quiet);
        assert!(!root.exists());
        for (level, disk) in [
            (Level::Quiet, "quiet\n"),
            (Level::Active, "active\n"),
            (Level::Delegate, "delegate\n"),
            (Level::Quiet, "quiet\n"),
        ] {
            assert_eq!(save(&root, level).unwrap(), Reading::Saved(level));
            assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), disk);
            assert_eq!(load(&root).unwrap(), Reading::Saved(level));
        }
    }

    #[test]
    fn malformed_values_explain_the_default_without_rewriting_the_file() {
        let scratch = Scratch::new("invalid");
        let path = scratch.0.join(FILE);
        for bad in [
            b"unknown\n".as_slice(),
            b"",
            b"active\nquiet\n",
            b"\xff",
            &[b'q'; 64],
        ] {
            fs::write(&path, bad).unwrap();
            let reading = load(&scratch.0).unwrap();
            assert_eq!(reading, Reading::Invalid);
            assert_eq!(reading.level(), Level::Quiet);
            assert_eq!(fs::read(&path).unwrap(), bad);
        }
        assert_eq!(
            save(&scratch.0, Level::Active).unwrap(),
            Reading::Saved(Level::Active)
        );
        assert_eq!(load(&scratch.0).unwrap(), Reading::Saved(Level::Active));
    }

    #[test]
    fn a_blocked_write_preserves_the_previous_preference() {
        let scratch = Scratch::new("blocked");
        let root = &scratch.0;
        save(root, Level::Active).unwrap();
        let writer = lock(&root.join(LOCK)).unwrap();
        assert!(save(root, Level::Delegate).is_err());
        drop(writer);
        fs::create_dir(root.join(STAGING)).unwrap();
        assert!(save(root, Level::Delegate).is_err());
        assert_eq!(load(root).unwrap(), Reading::Saved(Level::Active));
    }
}
