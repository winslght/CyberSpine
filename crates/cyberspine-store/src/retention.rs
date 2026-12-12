use super::{PrivacyLevel, Retention, Store, StoreError, TimestampMs, enum_name};
use rusqlite::params;

pub(super) const ACTION: &str = "retention_sweep";
pub(super) const PURGE: &str = "observation_purge";
const BATCH: u32 = 256;

/// Milliseconds from observation. The global Retention age is an upper bound.
#[derive(Clone, Copy, Debug)]
pub struct Ttls {
    pub public: u64,
    pub internal: u64,
    pub sensitive: u64,
    pub restricted: u64,
}

impl Default for Ttls {
    fn default() -> Self {
        Self {
            public: 86_400_000,
            internal: 43_200_000,
            sensitive: 3_600_000,
            restricted: 900_000,
        }
    }
}

impl Store {
    // Fail before reporting a drained backlog if a damaged row would escape
    // all four class queries. Never include the offending value in errors.
    pub(super) fn check_retention_metadata(db: &rusqlite::Connection) -> Result<(), StoreError> {
        if db
            .prepare(
                "SELECT 1 WHERE (SELECT count(*) FROM events) <> (SELECT count(*) FROM admitted_events)
             UNION ALL
             SELECT 1 FROM private_markers
             WHERE privacy IS NULL OR privacy NOT IN ('sensitive','restricted')
                OR typeof(observed_at_ms) <> 'integer'
                OR typeof(length_bucket) <> 'integer' OR length_bucket NOT BETWEEN 0 AND 64",
            )?
            .exists([])?
        {
            return Err(StoreError::Invalid("invalid retention metadata".into()));
        }
        Ok(())
    }

    /// One atomic batch, sharing the limit across classes and marker/event rows.
    /// Repeat with the same injected clock until zero to drain the backlog.
    pub fn sweep_batch(
        &mut self,
        now: TimestampMs,
        policy: Retention,
        ttls: Ttls,
        limit: u32,
    ) -> Result<usize, StoreError> {
        self.delete_batch(now, Some((policy, ttls)), limit)
    }

    /// Logically erase one privacy label in [start, end), oldest first.
    /// The caller supplies the audit clock and authorizes each bounded batch.
    pub fn purge_batch(
        &mut self,
        now: TimestampMs,
        label: PrivacyLevel,
        range: std::ops::Range<TimestampMs>,
        limit: u32,
    ) -> Result<usize, StoreError> {
        check_limit(limit)?;
        if range.is_empty() {
            return Err(StoreError::Invalid("empty purge interval".into()));
        }
        let class = enum_name(&label)?;
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::check_retention_metadata(&tx)?;
        let candidates = tx
            .prepare(
                "SELECT marker,id FROM retained_records
                 WHERE privacy=?1 AND observed_at_ms >= ?2 AND observed_at_ms < ?3
                 ORDER BY observed_at_ms, marker, id LIMIT ?4",
            )?
            .query_map(params![class, range.start, range.end, limit], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let count = candidates.len();
        if count > 0 {
            Self::verify_chain(&tx)?;
            for (marker, id) in candidates {
                remove(&tx, marker, id)?;
            }
            Self::write_audit(
                &tx,
                now,
                "store",
                PURGE,
                &class,
                serde_json::json!({
                    "start_ms":range.start,"end_exclusive_ms":range.end,"count":count
                }),
            )?;
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn prune_events_before(&mut self, cutoff: TimestampMs) -> Result<usize, StoreError> {
        self.drain_batches(cutoff, None)
    }

    pub fn retain(&mut self, now: TimestampMs, policy: Retention) -> Result<usize, StoreError> {
        let removed = self.drain_batches(now, Some((policy, Ttls::default())))?;
        // Expiry only drops derived references. History follows its class TTL.
        while self.connection.execute(
            "DELETE FROM current_state WHERE event_id IN (
                SELECT s.event_id FROM current_state s JOIN events e ON s.event_id=e.id
                WHERE e.valid_until_ms <= ?1 ORDER BY s.event_id LIMIT ?2)",
            params![now, BATCH],
        )? == BATCH as usize
        {}
        Ok(removed)
    }

    fn drain_batches(
        &mut self,
        now: TimestampMs,
        policy: Option<(Retention, Ttls)>,
    ) -> Result<usize, StoreError> {
        let mut total = 0;
        loop {
            let count = self.delete_batch(now, policy, BATCH)?;
            total += count;
            if count < BATCH as usize {
                return Ok(total);
            }
        }
    }

    fn delete_batch(
        &mut self,
        now: TimestampMs,
        policy: Option<(Retention, Ttls)>,
        limit: u32,
    ) -> Result<usize, StoreError> {
        check_limit(limit)?;
        let (caps, ttl) = policy.unwrap_or_default();
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::check_retention_metadata(&tx)?;
        let mut removed = 0;
        for (class, age, cap) in [
            ("restricted", ttl.restricted, caps.restricted),
            ("sensitive", ttl.sensitive, caps.sensitive),
            ("internal", ttl.internal, caps.internal),
            ("public", ttl.public, caps.public),
        ] {
            let cutoff = if policy.is_some() {
                now.saturating_sub_unsigned(age.min(caps.max_age_ms))
            } else {
                now
            };
            // Both rules discard a prefix of the same oldest-first ordering.
            let overflow = if policy.is_some() {
                tx.query_row(
                    "SELECT max(0, count(*) - ?2) FROM retained_records WHERE privacy=?1",
                    params![class, cap],
                    |r| r.get::<_, i64>(0),
                )?
            } else {
                0
            };
            let mut stmt = tx.prepare(
                "SELECT marker,id,observed_at_ms FROM retained_records WHERE privacy=?1
                 ORDER BY observed_at_ms, marker, id LIMIT ?2",
            )?;
            let candidates = stmt
                .query_map(params![class, limit - removed], |r| {
                    Ok((
                        r.get::<_, bool>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut count = 0;
            for (marker, id, time) in candidates {
                if time >= cutoff && i64::from(count) >= overflow {
                    break;
                }
                remove(&tx, marker, id)?;
                count += 1;
            }
            if count > 0 {
                Self::write_audit(
                    &tx,
                    now,
                    "store",
                    ACTION,
                    class,
                    serde_json::json!({"count":count,"cutoff_ms":cutoff}),
                )?;
                removed += count;
                if removed == limit {
                    break;
                }
            }
        }
        tx.commit()?;
        Ok(removed as usize)
    }
}

fn check_limit(limit: u32) -> Result<(), StoreError> {
    if limit == 0 || limit > BATCH {
        return Err(StoreError::Invalid("batch size must be 1..=256".into()));
    }
    Ok(())
}

fn remove(tx: &rusqlite::Transaction, marker: bool, id: i64) -> Result<(), StoreError> {
    let sql = if marker {
        "DELETE FROM private_markers WHERE rowid=?1"
    } else {
        "DELETE FROM events WHERE id=?1"
    };
    if tx.prepare_cached(sql)?.execute([id])? != 1 {
        return Err(StoreError::Invalid("retention delete failed".into()));
    }
    Ok(())
}
