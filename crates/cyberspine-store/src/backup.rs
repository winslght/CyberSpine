use super::{Store, StoreError, hex_digest, schema_version};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Keep this separately to detect accidental damage to the backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupReceipt {
    pub events: i64,
    pub current: i64,
    pub audit: usize,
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

    /// Capture committed state while the resident writer stays open.
    pub fn backup(&self, path: &Path) -> Result<BackupReceipt, StoreError> {
        Self::check_retention_metadata(&self.connection)?;
        let (events, current, audit) = self.counts()?;
        let name = path
            .to_str()
            .ok_or_else(|| StoreError::Invalid("expected UTF-8 path".into()))?;
        File::create_new(path)?;
        self.connection.execute("VACUUM INTO ?1", [name])?;
        let receipt = BackupReceipt {
            events,
            current,
            audit,
            sha256: checksum(path)?,
        };
        receipt.verify(path)?;
        Ok(receipt)
    }
}

impl BackupReceipt {
    /// Never initialize or migrate an unverified image.
    pub fn verify(&self, path: &Path) -> Result<(), StoreError> {
        if checksum(path)? != self.sha256 {
            return Err(StoreError::InvalidBackup);
        }
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let integrity: String = connection.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if integrity != "ok" || connection.prepare("PRAGMA foreign_key_check")?.exists([])? {
            return Err(StoreError::InvalidBackup);
        }
        match schema_version(&connection)?.as_str() {
            "2" if !connection
                .prepare(
                    "SELECT 1 FROM events WHERE privacy NOT IN ('public','internal')
                    OR typeof(observed_at_ms) <> 'integer'",
                )?
                .exists([])? => {}
            "3" => Store::check_retention_metadata(&connection)?,
            _ => return Err(StoreError::InvalidBackup),
        }
        let image = Store {
            connection,
            limits: Default::default(),
        };
        if image.counts()? != (self.events, self.current, self.audit) {
            return Err(StoreError::InvalidBackup);
        }
        Ok(())
    }

    pub fn restore(&self, image: &Path, destination: &Path) -> Result<(), StoreError> {
        self.verify(image)?;
        let mut source = File::open(image)?;
        let mut output = File::create_new(destination)?;
        io::copy(&mut source, &mut output)?;
        output.sync_all()?;
        drop(output);
        self.verify(destination)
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
