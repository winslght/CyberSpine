//! Durable, metadata-only FIFO for the resident's narrowing audit records.
use super::{Store, StoreError, TimestampMs};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use std::collections::BTreeSet;
mod guard;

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
fn snapshot(db: &Connection, fallback: bool) -> Result<Vec<Pending>, StoreError> {
    let mut stmt = db.prepare(if fallback {
        "SELECT id, created_at_ms, outcome, 1, '' FROM revocation_fallback ORDER BY id LIMIT ?1"
    } else {
        "SELECT id, created_at_ms, outcome, detail_json IS NULL, receipt
         FROM pending_revocations ORDER BY id LIMIT ?1"
    })?;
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
    if !fallback && records.len() > retained && retained != REVOCATION_CAPACITY {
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
        self.enqueue_with_purges(time, outcome, &BTreeSet::new())
    }

    pub fn enqueue_with_purges(
        &mut self,
        time: TimestampMs,
        outcome: RevocationOutcome,
        sources: &BTreeSet<String>,
    ) -> Result<(), StoreError> {
        self.invalidate_reviews();
        // Once there is a durable suffix no new row may overtake it.
        if self
            .connection
            .prepare("SELECT 1 FROM revocation_fallback UNION ALL SELECT 1 FROM revocation_guard WHERE live=0")?
            .exists([])?
        {
            return self.enqueue_fallback(time, outcome, None, sources);
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        guard::queue_sources(&tx, sources)?;
        let mut size: i64 = tx.query_row(
            "SELECT count(*) FROM pending_revocations WHERE id<>0",
            [],
            |row| row.get(0),
        )?;
        // At capacity, interrupted cleanup must not cause a false gap or
        // merge a new loss into an already audited marker. Validation here
        // is opportunistic: a damaged queue must still admit a revocation.
        if size >= REVOCATION_CAPACITY as i64
            && let Ok(records) = snapshot(&tx, false)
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

    /// Keep the first failed enqueue time and newest bounded suffix in
    /// one transaction, independently of primary inserts and audit health.
    pub fn enqueue_fallback(
        &mut self,
        time: TimestampMs,
        outcome: RevocationOutcome,
        gap: Option<i64>,
        sources: &BTreeSet<String>,
    ) -> Result<(), StoreError> {
        // A revocation admitted to either queue invalidates prior reviews,
        // matching enqueue_with_purges.
        self.invalidate_reviews();
        let tx = self.connection.transaction()?;
        guard::queue_sources(&tx, sources)?;
        let rows = snapshot(&tx, true)?;
        let retained = rows.iter().filter(|r| r.id != 0).count();
        if let Some(start) = gap.or_else(|| (retained == REVOCATION_CAPACITY).then(|| rows[0].time))
            && rows.first().is_none_or(|r| r.id != 0)
            && tx.execute(
                "INSERT INTO revocation_fallback VALUES(0,'overflow',?1)",
                [start],
            )? != 1
        {
            return Err(invalid());
        }
        if retained == REVOCATION_CAPACITY
            && tx.execute(
                "DELETE FROM revocation_fallback
                 WHERE id=(SELECT min(id) FROM revocation_fallback WHERE id>0)",
                [],
            )? != 1
        {
            return Err(invalid());
        }
        if tx.execute(
            "INSERT INTO revocation_fallback(outcome,created_at_ms) VALUES(?1,?2)",
            params![outcome.code(), time],
        )? != 1
        {
            return Err(invalid());
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn legacy_revocation_count(&self) -> Result<usize, StoreError> {
        snapshot(&self.connection, false).map(|records| records.len())
    }

    /// Includes a gap and any committed head awaiting deletion. Treat errors
    /// as degraded state. Require a successful flush before widening.
    pub fn pending_revocation_count(&self) -> Result<usize, StoreError> {
        Ok(self.legacy_revocation_count()?
            + snapshot(&self.connection, true)?.len()
            + self.connection.query_row(
                "SELECT count(*) FROM revocation_guard WHERE live=0",
                [],
                |r| r.get::<_, i64>(0),
            )? as usize)
    }

    /// Drain in insertion order. Returns the number removed, including any
    /// previously committed head. An error leaves the suffix retryable.
    pub fn flush_revocations(&mut self) -> Result<usize, StoreError> {
        // The resident Store holds an exclusive connection throughout.
        self.purge_revoked_sources()?;
        Self::verify_chain(&self.connection)?;
        let records = snapshot(&self.connection, false)?;
        let suffix = snapshot(&self.connection, true)?;
        let suffix_len = suffix.len();
        let mut count = records.len() + suffix.len();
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
        // A crash gap follows the old suffix but precedes any new
        // narrowing accepted while recovery was stalled. Clocks can repeat.
        let mut remaining = suffix.as_slice();
        if let Some((time, after_id)) = self
            .connection
            .query_row(
                "SELECT created_at_ms,after_id FROM revocation_guard WHERE live=0",
                [],
                |r| Ok((r.get(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
        {
            let (before, after) =
                remaining.split_at(remaining.partition_point(|r| r.id <= after_id));
            self.flush_suffix(before)?;
            remaining = after;
            let tx = self.connection.transaction()?;
            Self::write_audit(
                &tx,
                time,
                "agent",
                "revocation_overflow",
                "resident",
                Value::Null,
            )?;
            if tx.execute("DELETE FROM revocation_guard WHERE live=0", [])? != 1 {
                return Err(invalid());
            }
            tx.commit()?;
            count += 1;
        }
        self.flush_suffix(remaining)?;
        if suffix_len > 0 {
            // Fallback suffix audit entries are first written at replay,
            // so the revision advances then: a proof issued before the
            // replay must not authorize a grant against the new audit
            // state. Primary queue replay only cleans up receipts for
            // entries whose admission already invalidated reviews.
            self.invalidate_reviews();
        }
        Ok(count)
    }

    fn flush_suffix(&mut self, suffix: &[Pending]) -> Result<(), StoreError> {
        // Unlike the receipt-based primary queue, suffix deletion and
        // audit insertion commit together. A failed delete rolls both back.
        for row in suffix {
            let tx = self.connection.transaction()?;
            Self::write_audit(&tx, row.time, "agent", row.action, row.subject, Value::Null)?;
            if tx.execute("DELETE FROM revocation_fallback WHERE id=?1", [row.id])? != 1 {
                return Err(invalid());
            }
            tx.commit()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
