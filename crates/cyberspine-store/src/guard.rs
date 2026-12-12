use super::{Store, StoreError};
use rusqlite::Connection;

/// Per-write permission. Restricted facts always use a marker.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveStorage {
    #[default]
    Marker,
    AllowPlaintext,
}

/// Soft admission limits for facts, including markers. Audit remains writable.
#[derive(Default, Clone, Copy)]
pub struct WriteLimits {
    pub max_bytes: Option<u64>,
    pub max_rows: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Limit {
    Bytes,
    Rows,
}

impl Store {
    pub fn set_write_limits(&mut self, limits: WriteLimits) {
        self.limits = limits;
    }
}

impl WriteLimits {
    pub(super) fn check(self, db: &Connection) -> Result<(), StoreError> {
        if let Some(max) = self.max_bytes {
            // Include pages committed to WAL but not yet checkpointed.
            let bytes: i64 = db.query_row(
                "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size",
                [],
                |r| r.get(0),
            )?;
            if nonnegative(bytes)? >= max
                || (match db.path() {
                    Some(path) if !path.is_empty() => std::fs::metadata(path)?.len() >= max,
                    _ => false,
                })
            {
                return Err(StoreError::CircuitOpen(Limit::Bytes));
            }
        }
        if let Some(max) = self.max_rows {
            let rows: i64 = db.query_row(
                "SELECT (SELECT count(*) FROM events) + (SELECT count(*) FROM private_markers)
                        + (SELECT count(*) FROM audit)",
                [],
                |r| r.get(0),
            )?;
            if nonnegative(rows)? >= max {
                return Err(StoreError::CircuitOpen(Limit::Rows));
            }
        }
        Ok(())
    }
}

fn nonnegative(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError::Invalid("invalid ledger size".into()))
}
