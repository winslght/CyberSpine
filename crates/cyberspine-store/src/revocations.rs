//! Durable, metadata-only FIFO for the resident's narrowing audit records.
use super::{Store, StoreError, TimestampMs};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::Value;

pub const REVOCATION_CAPACITY: usize = 64;

/// Only for settings that have already narrowed access, or an emergency stop.
/// Confirmation describes the original decision and grants no authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevocationOutcome {
    Confirmed,
    NonWidening,
    EmergencyStop,
}

impl RevocationOutcome {
    fn code(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::NonWidening => "non_widening",
            Self::EmergencyStop => "emergency_stop",
        }
    }
}

struct Pending {
    id: i64,
    time: TimestampMs,
    action: &'static str,
    subject: &'static str,
    receipt: String,
}

fn invalid() -> StoreError {
    StoreError::Invalid("invalid pending revocation".into())
}

// Validate the entire bounded snapshot before reporting backlog or replaying
// any prefix. Never copy untrusted text into the audit chain or diagnostics.
fn snapshot(db: &Connection) -> Result<Vec<Pending>, StoreError> {
    let mut stmt = db.prepare(
        "SELECT id, created_at_ms, outcome, detail_json IS NULL, receipt
         FROM pending_revocations ORDER BY id LIMIT ?1",
    )?;
    let mut rows = stmt.query([REVOCATION_CAPACITY as i64 + 2])?;
    let mut records = Vec::new();
    let mut retained = 0;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let time: i64 = row.get(1)?;
        let (action, subject) = match (id, row.get_ref(2)?.as_str().map_err(|_| invalid())?) {
            (0, "overflow") => ("revocation_overflow", "resident"),
            (1.., "confirmed") => ("settings_applied", "confirmed"),
            (1.., "non_widening") => ("settings_applied", "non_widening"),
            (1.., "emergency_stop") => ("emergency_stop", "resident"),
            _ => return Err(invalid()),
        };
        retained += usize::from(id != 0);
        if retained > REVOCATION_CAPACITY || !row.get::<_, bool>(3)? {
            return Err(invalid());
        }
        let receipt = row.get_ref(4)?.as_str().map_err(|_| invalid())?;
        if !receipt.is_empty()
            && (!records.is_empty()
                || receipt.len() != 64
                || !db
                    .prepare(
                        "SELECT 1 FROM audit WHERE hash=?1 AND created_at_ms=?2 AND actor='agent'
                         AND action=?3 AND subject=?4 AND detail_json='null'",
                    )?
                    .exists(params![receipt, time, action, subject])?)
        {
            return Err(invalid());
        }
        records.push(Pending {
            id,
            time,
            action,
            subject,
            receipt: receipt.to_owned(),
        });
    }
    if records.len() > retained && retained != REVOCATION_CAPACITY {
        return Err(invalid());
    }
    Ok(records)
}

impl Store {
    /// Commit independently of audit availability. Never gate narrowing on
    /// success. Overflow retains the first lost timestamp across restarts.
    pub fn enqueue_revocation(
        &mut self,
        time: TimestampMs,
        outcome: RevocationOutcome,
    ) -> Result<(), StoreError> {
        self.invalidate_reviews();
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut size: i64 = tx.query_row(
            "SELECT count(*) FROM pending_revocations WHERE id<>0",
            [],
            |row| row.get(0),
        )?;
        // At capacity, interrupted cleanup must not cause a false gap or
        // merge a new loss into an already audited marker. Validation here
        // is opportunistic: a damaged queue must still admit a revocation.
        if size >= REVOCATION_CAPACITY as i64
            && let Ok(records) = snapshot(&tx)
            && let Some(head) = records.first()
            && !head.receipt.is_empty()
            && Self::verify_chain(&tx).is_ok()
        {
            if tx.execute("DELETE FROM pending_revocations WHERE id=?1", [head.id])? != 1 {
                return Err(invalid());
            }
            size -= i64::from(head.id != 0);
        }
        if tx.execute(
            "INSERT INTO pending_revocations(outcome,created_at_ms) VALUES (?1,?2)",
            params![outcome.code(), time],
        )? != 1
        {
            return Err(invalid());
        }
        if size >= REVOCATION_CAPACITY as i64 {
            // If a damaged evictee has no clock, use detection time. No
            // other fields from that record are eligible for the marker.
            tx.execute(
                "INSERT INTO pending_revocations(id,outcome,created_at_ms)
                 SELECT 0,'overflow',CASE WHEN typeof(created_at_ms)='integer' THEN created_at_ms ELSE ?1 END
                 FROM pending_revocations WHERE id<>0 ORDER BY id LIMIT 1
                 ON CONFLICT(id) DO NOTHING",
                [time],
            )?;
            let excess = size + 1 - REVOCATION_CAPACITY as i64;
            if tx.execute(
                "DELETE FROM pending_revocations WHERE EXISTS
                    (SELECT 1 FROM pending_revocations WHERE id=0)
                 AND id IN (SELECT id FROM pending_revocations WHERE id<>0 ORDER BY id LIMIT ?1)",
                [excess],
            )? as i64
                != excess
            {
                return Err(invalid());
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Includes a gap and any committed head awaiting deletion. Treat errors
    /// as degraded state. Require a successful flush before widening.
    pub fn pending_revocation_count(&self) -> Result<usize, StoreError> {
        snapshot(&self.connection).map(|records| records.len())
    }

    /// Drain in insertion order. Returns the number removed, including any
    /// previously committed head. An error leaves the suffix retryable.
    pub fn flush_revocations(&mut self) -> Result<usize, StoreError> {
        // The resident Store holds an exclusive connection throughout.
        Self::verify_chain(&self.connection)?;
        let records = snapshot(&self.connection)?;
        let count = records.len();
        for head in records {
            let tx = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let receipt = if head.receipt.is_empty() {
                let entry = Self::write_audit(
                    &tx,
                    head.time,
                    "agent",
                    head.action,
                    head.subject,
                    Value::Null,
                )?;
                if tx.execute(
                    "UPDATE pending_revocations SET receipt=?1 WHERE id=?2 AND receipt=''",
                    params![entry.hash, head.id],
                )? != 1
                {
                    return Err(invalid());
                }
                entry.hash
            } else {
                head.receipt
            };
            tx.commit()?;
            // A crash here leaves the exact chain hash, even when adjacent
            // entries have identical clocks and outcomes.
            if self.connection.execute(
                "DELETE FROM pending_revocations WHERE id=?1 AND receipt=?2",
                params![head.id, receipt],
            )? != 1
            {
                return Err(invalid());
            }
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests;
