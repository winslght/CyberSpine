//! The exclusive resident reserves a revision before serving reviews. Shared
//! approval connections never start a settings epoch.
use super::{AuditEntry, Store, StoreError, TimestampMs};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Opaque identity to bind alongside the canonical candidate digest. This is
/// neither confirmation nor authority to apply settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsRevision {
    counter: i64,
    epoch: [u8; 16],
}

fn unavailable() -> StoreError {
    StoreError::Invalid("settings revision unavailable or stale".into())
}

impl SettingsRevision {
    // Detect accidental damage, including a plausible positive counter edit.
    // This cannot authenticate a database against a malicious local writer.
    fn checksum(self) -> [u8; 32] {
        Sha256::new()
            .chain_update(b"settings-revision-v1")
            .chain_update(self.counter.to_be_bytes())
            .chain_update(self.epoch)
            .finalize()
            .into()
    }

    pub(super) fn seed(db: &Connection) -> Result<(), StoreError> {
        let initial = Self {
            counter: 0,
            epoch: [0; 16],
        };
        db.execute(
            "INSERT INTO settings_revision VALUES (1,0,?1,?2)",
            params![initial.epoch, initial.checksum()],
        )?;
        Ok(())
    }

    pub(super) fn read(db: &Connection) -> Result<Self, StoreError> {
        let (current, checksum) = db.query_row(
            "SELECT counter,epoch,checksum FROM settings_revision
             WHERE id=1 AND (SELECT count(*) FROM settings_revision)=1",
            [],
            |row| {
                Ok((
                    Self {
                        counter: row.get(0)?,
                        epoch: row.get(1)?,
                    },
                    row.get::<_, [u8; 32]>(2)?,
                ))
            },
        )?;
        if current.counter < 0 || current.checksum() != checksum {
            return Err(unavailable());
        }
        Ok(current)
    }

    fn advance(self, db: &Connection, epoch: [u8; 16]) -> Result<Self, StoreError> {
        let next = Self {
            counter: self.counter.checked_add(1).ok_or_else(unavailable)?,
            epoch,
        };
        if db.execute(
            "UPDATE settings_revision SET counter=?1,epoch=?2,checksum=?3 WHERE id=1 AND counter=?4",
            params![next.counter, next.epoch, next.checksum(), self.counter],
        )? != 1 || Self::read(db)? != next {
            return Err(unavailable());
        }
        Ok(next)
    }

    pub(super) fn boot(db: &mut Connection) -> Result<Self, StoreError> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // A fresh nonce also separates divergent restores of the same backup.
        let epoch = tx.query_row("SELECT randomblob(16)", [], |row| row.get(0))?;
        let next = Self::read(&tx)?.advance(&tx, epoch)?;
        tx.commit()?;
        Ok(next)
    }
}

impl Store {
    /// Capture at review time. Errors disable widening only.
    pub fn settings_revision(&self) -> Result<SettingsRevision, StoreError> {
        let current = self.revision.ok_or_else(unavailable)?;
        if SettingsRevision::read(&self.connection)? != current {
            return Err(unavailable());
        }
        Ok(current)
    }

    /// After policy and single-use witness validation, pass the revision from
    /// the review, never a freshly fetched replacement. Publish only on success.
    pub fn commit_settings_widening(
        &mut self,
        time: TimestampMs,
        reviewed: SettingsRevision,
    ) -> Result<AuditEntry, StoreError> {
        if self.revision != Some(reviewed) {
            return Err(unavailable());
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if SettingsRevision::read(&tx)? != reviewed {
            return Err(unavailable());
        }
        let entry = Self::write_audit(
            &tx,
            time,
            "agent",
            "settings_applied",
            "confirmed",
            Value::Null,
        )?;
        let next = reviewed.advance(&tx, reviewed.epoch)?;
        tx.commit()?;
        self.revision = Some(next);
        Ok(entry)
    }

    // Narrowing has already taken effect. Invalidate even if the subsequent
    // audit/queue write fails. A failed rotation disables widening until reopen.
    pub(super) fn invalidate_reviews(&mut self) {
        if let Some(current) = self.revision.take() {
            self.revision = self.rotate_revision(current).ok();
        }
    }

    fn rotate_revision(
        &mut self,
        current: SettingsRevision,
    ) -> Result<SettingsRevision, StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if SettingsRevision::read(&tx)? != current {
            return Err(unavailable());
        }
        let next = current.advance(&tx, current.epoch)?;
        tx.commit()?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests;
