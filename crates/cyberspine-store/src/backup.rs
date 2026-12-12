use super::{Store, StoreError, hex_digest, schema_version};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Keep this separately to detect accidental damage to the backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupReceipt {
    pub events: i64,
    pub current: i64,
    pub audit: usize,
    /// Older receipts cover markers only through the file digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markers: Option<i64>,
    pub sha256: String,
}

impl Store {
    fn counts(&self) -> Result<(i64, i64, usize), StoreError> {
        let (events, current) = self.connection.query_row(
            "SELECT (SELECT count(*) FROM events), (SELECT count(*) FROM current_state)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((events, current, self.verify_audit_chain()?))
    }

    /// Capture committed state while the exclusive resident writer stays open.
    /// Full, unencrypted image. Use a private directory and protect the receipt.
    pub fn backup(&self, path: &Path) -> Result<BackupReceipt, StoreError> {
        Self::check_retention_metadata(&self.connection)?;
        let (events, current, audit) = self.counts()?;
        let markers =
            self.connection
                .query_row("SELECT count(*) FROM private_markers", [], |r| r.get(0))?;
        let stage = Stage::new(path)?;
        let name = stage
            .0
            .to_str()
            .ok_or_else(|| StoreError::Invalid("expected UTF-8 path".into()))?;
        self.connection.execute("VACUUM INTO ?1", [name])?;
        File::options().write(true).open(&stage.0)?.sync_all()?;
        let receipt = BackupReceipt {
            markers: Some(markers),
            events,
            current,
            audit,
            sha256: checksum(&stage.0)?,
        };
        receipt.verify(&stage.0)?;
        stage.publish(path)?;
        Ok(receipt)
    }
}

impl BackupReceipt {
    /// Never initialize or migrate an unverified image.
    pub fn verify(&self, path: &Path) -> Result<(), StoreError> {
        if checksum(path)? != self.sha256 {
            return Err(StoreError::InvalidBackup);
        }
        reject_sidecars(path)?;
        self.verify_database(path)
            .map_err(|_| StoreError::InvalidBackup)
    }

    fn verify_database(&self, path: &Path) -> Result<(), StoreError> {
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let integrity: String = connection.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if integrity != "ok" || connection.prepare("PRAGMA foreign_key_check")?.exists([])? {
            return Err(StoreError::InvalidBackup);
        }
        let version = schema_version(&connection)?;
        let markers: i64 = match version.as_str() {
            "2" if !connection
                .prepare(
                    "SELECT 1 FROM events WHERE privacy NOT IN ('public','internal')
                    OR typeof(observed_at_ms) <> 'integer'",
                )?
                .exists([])? =>
            {
                0
            }
            "3" | "4" | "5" | "6" => {
                Store::check_retention_metadata(&connection)?;
                connection.query_row("SELECT count(*) FROM private_markers", [], |r| r.get(0))?
            }
            _ => return Err(StoreError::InvalidBackup),
        };
        if self.markers.is_some_and(|expected| expected != markers) {
            return Err(StoreError::InvalidBackup);
        }
        let image = Store {
            revision: None,
            connection,
            limits: Default::default(),
        };
        if matches!(version.as_str(), "5" | "6") {
            super::SettingsRevision::read(&image.connection)?;
        }
        if matches!(version.as_str(), "4" | "5") {
            image.legacy_revocation_count()?;
        } else if version == "6" {
            image.pending_revocation_count()?;
        }
        if image.counts()? != (self.events, self.current, self.audit) {
            return Err(StoreError::InvalidBackup);
        }
        Ok(())
    }

    pub fn restore(&self, image: &Path, destination: &Path) -> Result<(), StoreError> {
        self.verify(image)?;
        let mut source = File::open(image)?;
        let stage = Stage::new(destination)?;
        let mut output = File::options().write(true).open(&stage.0)?;
        io::copy(&mut source, &mut output)?;
        output.sync_all()?;
        drop(output);
        self.verify(&stage.0)?;
        stage.publish(destination)
    }
}

// Only standalone images are covered by a receipt. Never replay unrelated
// WAL or rollback journals into a verified main file.
fn reject_sidecars(path: &Path) -> Result<(), StoreError> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        if Path::new(&name).try_exists()? {
            return Err(StoreError::InvalidBackup);
        }
    }
    Ok(())
}

// Same-directory staging in a trusted private directory. A hard link is
// atomic and refuses an existing name even if another publisher wins.
struct Stage(PathBuf);

impl Stage {
    fn new(destination: &Path) -> Result<Self, StoreError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if destination.try_exists()? {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        reject_sidecars(destination)?;
        let mut name = std::path::absolute(destination)?.into_os_string();
        name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let path = PathBuf::from(name);
        reject_sidecars(&path)?;
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&path)?;
        Ok(Self(path))
    }

    fn publish(self, destination: &Path) -> Result<(), StoreError> {
        reject_sidecars(destination)?;
        fs::hard_link(&self.0, destination)?;
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn checksum(path: &Path) -> Result<String, StoreError> {
    let mut file = File::open(path)?;
    let mut buffer = [0; 32768];
    let mut digest = Sha256::new();
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hex_digest(&digest.finalize()));
        }
        digest.update(&buffer[..n]);
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[test]
fn interrupted_stage_is_private_and_late_destination_is_never_replaced() {
    let dir = super::tests::TempDir::new();
    let destination = dir.0.join("backup");
    {
        let stage = Stage::new(&destination).unwrap();
        fs::write(&stage.0, b"partial").unwrap();
        assert!(!destination.exists());
    }
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);

    let stage = Stage::new(&destination).unwrap();
    fs::write(&destination, b"winner").unwrap();
    assert!(stage.publish(&destination).is_err());
    assert_eq!(fs::read(&destination).unwrap(), b"winner");
}
