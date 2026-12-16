//! SQLite state, event, and audit ledger.
//!
//! The store is deliberately boring: explicit tables, explicit migrations,
//! WAL for file databases, append-only events/audit, and a SHA-256 audit hash
//! chain. Derived context can be recomputed; raw ledger rows are not rewritten.

use cyberspine_core::{Fact, PrivacyLevel, TimestampMs};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub mod approvals;
mod backup;
mod export;
mod guard;
mod retention;
mod revisions;
mod revocations;
pub use backup::BackupReceipt;
pub use export::{SummaryCategory, SummaryRow};
pub use guard::{Limit, SensitiveStorage, WriteLimits};
pub use retention::Ttls;
pub use revisions::SettingsRevision;
pub use revocations::{REVOCATION_CAPACITY, RevocationOutcome};

#[derive(Debug, Clone, Copy)]
pub struct Retention {
    pub max_age_ms: u64,
    pub public: u32,
    pub internal: u32,
    pub sensitive: u32,
    pub restricted: u32,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            max_age_ms: 86_400_000,
            public: 10_000,
            internal: 5_000,
            sensitive: 500,
            restricted: 100,
        }
    }
}

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

pub struct Store {
    connection: Connection,
    limits: WriteLimits,
    revision: Option<SettingsRevision>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub created_at_ms: TimestampMs,
    pub actor: String,
    pub action: String,
    pub subject: String,
    pub detail: Value,
    pub previous_hash: String,
    pub hash: String,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::open_file(path.as_ref(), true)
    }

    fn open_file(path: &Path, exclusive: bool) -> Result<Self, StoreError> {
        let connection = Connection::open(path)?;
        // Exclusive opens fail fast when another resident holds the
        // store. Shared opens (approval ledger) may race one writer,
        // where waiting for the local lock beats a spurious busy error.
        let busy = if exclusive { 250 } else { 5_000 };
        connection.busy_timeout(std::time::Duration::from_millis(busy))?;
        if exclusive {
            connection.execute_batch("PRAGMA locking_mode = EXCLUSIVE;")?;
        }
        let mode: String = connection.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(StoreError::Invalid("WAL unavailable".into()));
        }
        // A revision must survive power loss before it can be exposed.
        connection.execute_batch("PRAGMA synchronous = FULL;")?;
        Self::initialize(connection, exclusive)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::initialize(Connection::open_in_memory()?, true)
    }

    fn initialize(mut connection: Connection, resident: bool) -> Result<Self, StoreError> {
        connection.execute_batch("PRAGMA foreign_keys = ON;")?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let empty: bool =
            tx.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                r.get(0)
            })?;
        if empty {
            tx.execute_batch(include_str!("v1.sql"))?;
        }
        let version = schema_version(&tx)?;
        match version.as_str() {
            "1" => tx.execute_batch(include_str!("v2.sql"))?,
            "2" | "3" | "4" | "5" | "6" => (),
            version => return Err(StoreError::UnsupportedSchema(version.into())),
        }
        if matches!(version.as_str(), "1" | "2") {
            tx.execute_batch(include_str!("v3.sql"))?;
        }
        if matches!(version.as_str(), "1" | "2" | "3") {
            tx.execute_batch(include_str!("v4.sql"))?;
        }
        if !matches!(version.as_str(), "5" | "6") {
            tx.execute_batch(include_str!("v5.sql"))?;
            SettingsRevision::seed(&tx)?;
        }
        if version != "6" {
            tx.execute_batch(include_str!("v6.sql"))?;
        }
        if resident {
            Self::recover_revocation_guard(&tx)?;
        }
        Self::check_retention_metadata(&tx)?;
        tx.commit()?;
        // Revision damage must not prevent opening the revocation ledger.
        let revision = if resident {
            SettingsRevision::boot(&mut connection).ok()
        } else {
            None
        };
        Ok(Self {
            revision,
            connection,
            limits: WriteLimits::default(),
        })
    }

    pub fn append_fact(&mut self, fact: &Fact) -> Result<bool, StoreError> {
        self.append_fact_with_storage(fact, None, SensitiveStorage::Marker)
    }

    /// Commit a new event, its head update and a payload-free audit record together.
    pub fn append_audited_fact(
        &mut self,
        fact: &Fact,
        now: TimestampMs,
    ) -> Result<bool, StoreError> {
        self.append_fact_with_storage(fact, Some(now), SensitiveStorage::Marker)
    }

    /// Pass an audit time for atomic admission logging. Markers omit the
    /// original ID, so each marker admission is a distinct observation.
    pub fn append_fact_with_storage(
        &mut self,
        fact: &Fact,
        audit_at: Option<TimestampMs>,
        storage: SensitiveStorage,
    ) -> Result<bool, StoreError> {
        fact.validate()
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let payload_json = serde_json::to_string(&fact.payload)?;
        let privacy = enum_name(&fact.privacy)?;

        let transaction = self.connection.transaction()?;
        self.limits.check(&transaction)?;
        let marker = match fact.privacy {
            PrivacyLevel::Restricted => true,
            PrivacyLevel::Sensitive => storage == SensitiveStorage::Marker,
            PrivacyLevel::Public | PrivacyLevel::Internal => false,
        };
        let inserted = if marker {
            // Never bind the payload, ID or dedupe key to SQLite. An older
            // low-privacy head must not survive a newer private observation.
            transaction.execute(
                "DELETE FROM current_state WHERE source=?1 AND kind=?2 AND observed_at_ms <= ?3",
                params![fact.source, fact.kind, fact.observed_at_ms],
            )?;
            if transaction.execute(
                "INSERT INTO private_markers VALUES (?1, ?2, ?3)",
                params![privacy, fact.observed_at_ms, payload_json.len().ilog2()],
            )? != 1
            {
                return Err(StoreError::Invalid("marker admission failed".into()));
            }
            1
        } else {
            let availability = enum_name(&fact.availability)?;
            transaction.execute(
                "INSERT INTO events (
                fact_id, source, kind, observed_at_ms, valid_until_ms,
                privacy, availability, dedupe_key, payload_json, sensitive_plaintext
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(fact_id) DO NOTHING",
                params![
                    fact.id,
                    fact.source,
                    fact.kind,
                    fact.observed_at_ms,
                    fact.valid_until_ms,
                    privacy,
                    availability,
                    fact.dedupe_key,
                    payload_json,
                    fact.privacy == PrivacyLevel::Sensitive,
                ],
            )?
        };

        if inserted > 0
            && let Some(now) = audit_at
        {
            Self::write_audit(
                &transaction,
                now,
                "agent",
                "fact_admitted",
                "sensor",
                Value::Null,
            )?;
        }
        transaction.commit()?;
        Ok(inserted > 0)
    }

    pub fn recent_facts(&self, limit: usize) -> Result<Vec<Fact>, StoreError> {
        self.read_facts(
            "SELECT fact_id, source, kind, observed_at_ms, valid_until_ms,
                    privacy, availability, dedupe_key, payload_json
             FROM admitted_events ORDER BY observed_at_ms DESC, id DESC LIMIT ?1",
            [limit as i64],
        )
    }

    /// Read live heads only. Never fall back to an older event after expiry.
    pub fn current_facts(&self, now: TimestampMs) -> Result<Vec<Fact>, StoreError> {
        self.current_facts_after(now, 0)
    }

    /// Capture the latest event position without changing retained history.
    pub fn live_position(&self) -> Result<i64, StoreError> {
        Ok(self
            .connection
            .query_row("SELECT coalesce(max(id), 0) FROM events", [], |row| {
                row.get(0)
            })?)
    }

    /// Read only heads admitted after a captured position, even within the same wall millisecond.
    pub fn current_facts_after(
        &self,
        now: TimestampMs,
        position: i64,
    ) -> Result<Vec<Fact>, StoreError> {
        self.read_facts(
            "SELECT e.fact_id, e.source, e.kind, e.observed_at_ms, e.valid_until_ms,
                    e.privacy, e.availability, e.dedupe_key, e.payload_json
             FROM current_state s JOIN admitted_events e ON e.id = s.event_id
             WHERE e.observed_at_ms <= ?1 AND (e.valid_until_ms IS NULL OR e.valid_until_ms > ?1)
             AND e.id > ?2",
            params![now, position],
        )
    }

    /// Resident revocation is audited separately so a failed audit cannot
    /// roll back erasure. Foreign keys and event_delete remove heads and
    /// search entries. Markers have no source, so forget all of them.
    pub fn purge_cached_source(&mut self, source: &str) -> Result<(), StoreError> {
        let tx = self.connection.transaction()?;
        tx.execute("DELETE FROM events WHERE source = ?1", [source])?;
        tx.execute("DELETE FROM private_markers", [])?;
        // A trigger can silently ignore a DELETE. Never acknowledge a
        // purge that would permit those rows to resurface on reactivation.
        if tx
            .prepare(
                "SELECT 1 FROM events WHERE source = ?1 UNION ALL SELECT 1 FROM private_markers",
            )?
            .exists([source])?
        {
            return Err(StoreError::Invalid("source purge incomplete".into()));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn clear_current_source(&mut self, source: &str) -> Result<(), StoreError> {
        self.connection
            .execute("DELETE FROM current_state WHERE source = ?1", [source])?;
        Ok(())
    }

    fn read_facts(
        &self,
        sql: &str,
        parameters: impl rusqlite::Params,
    ) -> Result<Vec<Fact>, StoreError> {
        let mut statement = self.connection.prepare(sql)?;
        let rows = statement.query_map(parameters, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
            ))
        })?;

        let mut facts = Vec::new();
        for row in rows {
            let (
                id,
                source,
                kind,
                observed_at_ms,
                valid_until_ms,
                privacy,
                availability,
                dedupe_key,
                payload_json,
            ) = row?;
            let invalid = || StoreError::Invalid("invalid stored fact".into());
            let fact = Fact {
                id,
                source,
                kind,
                observed_at_ms,
                valid_until_ms,
                privacy: serde_json::from_value(Value::String(privacy)).map_err(|_| invalid())?,
                availability: serde_json::from_value(Value::String(availability))
                    .map_err(|_| invalid())?,
                dedupe_key,
                payload: serde_json::from_str(&payload_json).map_err(|_| invalid())?,
            };
            fact.validate().map_err(|_| invalid())?;
            facts.push(fact);
        }
        Ok(facts)
    }

    pub fn append_audit(
        &mut self,
        created_at_ms: TimestampMs,
        actor: &str,
        action: &str,
        subject: &str,
        detail: Value,
    ) -> Result<AuditEntry, StoreError> {
        if matches!(
            action,
            approvals::ACTION | retention::ACTION | retention::PURGE
        ) {
            return Err(StoreError::Invalid("reserved audit action".into()));
        }
        match (actor, action, subject) {
            // Only commit_settings_widening may record a new confirmed grant.
            (_, "settings_applied", "confirmed") => {
                return Err(StoreError::Invalid("reserved audit action".into()));
            }
            ("agent", "settings_applied", "non_widening")
            | ("agent", "emergency_stop", "resident") => self.invalidate_reviews(),
            _ => {}
        }
        let transaction = self.connection.transaction()?;
        let entry = Self::write_audit(&transaction, created_at_ms, actor, action, subject, detail)?;
        transaction.commit()?;
        Ok(entry)
    }

    fn write_audit(
        transaction: &rusqlite::Transaction<'_>,
        created_at_ms: TimestampMs,
        actor: &str,
        action: &str,
        subject: &str,
        detail: Value,
    ) -> Result<AuditEntry, StoreError> {
        let previous_hash = transaction
            .query_row(
                "SELECT hash FROM audit ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_else(|| GENESIS_HASH.to_owned());
        let detail_json = serde_json::to_string(&detail)?;
        let hash = audit_hash(
            &previous_hash,
            created_at_ms,
            actor,
            action,
            subject,
            &detail_json,
        );
        let written = transaction.execute(
            "INSERT INTO audit (
                created_at_ms, actor, action, subject, detail_json,
                previous_hash, hash
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                created_at_ms,
                actor,
                action,
                subject,
                detail_json,
                previous_hash,
                hash,
            ],
        )?;
        if written != 1 {
            return Err(StoreError::AuditChainBroken);
        }
        let id = transaction.last_insert_rowid();
        Ok(AuditEntry {
            id,
            created_at_ms,
            actor: actor.to_owned(),
            action: action.to_owned(),
            subject: subject.to_owned(),
            detail,
            previous_hash,
            hash,
        })
    }

    pub fn verify_audit_chain(&self) -> Result<usize, StoreError> {
        Self::verify_chain(&self.connection).map(|(count, _)| count)
    }

    /// Check a metadata-only ledger without exposing its contents to the caller.
    pub fn verify_empty_audit_details(&self) -> Result<usize, StoreError> {
        let (count, empty) = Self::verify_chain(&self.connection)?;
        if !empty {
            return Err(StoreError::Invalid("unexpected audit detail".into()));
        }
        Ok(count)
    }

    fn verify_chain(connection: &Connection) -> Result<(usize, bool), StoreError> {
        let mut statement = connection.prepare(
            "SELECT created_at_ms, actor, action, subject, detail_json,
                    previous_hash, hash
             FROM audit ORDER BY id ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })?;

        let mut empty = true;
        let mut expected_previous = GENESIS_HASH.to_owned();
        let mut count = 0;
        for row in rows {
            let (created_at_ms, actor, action, subject, detail_json, previous_hash, hash) = row?;
            if previous_hash != expected_previous {
                return Err(StoreError::AuditChainBroken);
            }
            let expected_hash = audit_hash(
                &previous_hash,
                created_at_ms,
                &actor,
                &action,
                &subject,
                &detail_json,
            );
            if hash != expected_hash {
                return Err(StoreError::AuditChainBroken);
            }
            empty &= detail_json == "null";
            expected_previous = hash;
            count += 1;
        }
        Ok((count, empty))
    }

    /// No fallback to an older observation when the latest expires.
    pub fn current_fact_id(
        &self,
        source: &str,
        kind: &str,
        now_ms: TimestampMs,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT e.fact_id FROM current_state s JOIN admitted_events e ON e.id = s.event_id
             WHERE s.source = ?1 AND s.kind = ?2
             AND (e.valid_until_ms IS NULL OR e.valid_until_ms > ?3)",
                params![source, kind, now_ms],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Search a literal phrase in retained low-privacy metadata.
    pub fn search_fact_ids(&self, phrase: &str, limit: u32) -> Result<Vec<String>, StoreError> {
        let query = format!("\"{}\"", phrase.replace('"', "\"\""));
        let mut stmt = self.connection.prepare(
            "SELECT e.fact_id FROM event_search JOIN admitted_events e ON e.id = event_search.rowid
             WHERE e.privacy IN ('public', 'internal') AND event_search MATCH ?1 ORDER BY e.observed_at_ms DESC, e.id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![query, limit], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn schema_version(connection: &Connection) -> Result<String, StoreError> {
    Ok(connection.query_row(
        "SELECT value FROM schema_meta WHERE key = 'schema_version'",
        [],
        |r| r.get(0),
    )?)
}

fn enum_name<T: Serialize>(value: &T) -> Result<String, StoreError> {
    match serde_json::to_value(value)? {
        Value::String(name) => Ok(name),
        _ => Err(StoreError::Invalid("expected string enum".into())),
    }
}

fn audit_hash(
    previous_hash: &str,
    created_at_ms: TimestampMs,
    actor: &str,
    action: &str,
    subject: &str,
    detail_json: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(previous_hash.as_bytes());
    hasher.update(b"\n");
    hasher.update(created_at_ms.to_string().as_bytes());
    hasher.update(b"\n");
    hasher.update(actor.as_bytes());
    hasher.update(b"\n");
    hasher.update(action.as_bytes());
    hasher.update(b"\n");
    hasher.update(subject.as_bytes());
    hasher.update(b"\n");
    hasher.update(detail_json.as_bytes());
    hex_digest(&hasher.finalize())
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(&mut output, "{byte:02x}").expect("writing to String cannot fail");
    }
    output
}

#[derive(Debug)]
pub enum StoreError {
    Io(std::io::Error),
    InvalidBackup,
    CircuitOpen(Limit),
    UnsupportedSchema(String),
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    Invalid(String),
    AuditChainBroken,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "store I/O error: {error}"),
            Self::CircuitOpen(limit) => {
                write!(formatter, "fact admission limit reached ({limit:?})")
            }
            Self::InvalidBackup => write!(formatter, "backup verification failed"),
            Self::UnsupportedSchema(version) => write!(
                formatter,
                "unsupported ledger schema {version}, expected v1 through v5, downgrade refused"
            ),
            Self::Sqlite(error) => write!(formatter, "sqlite error: {error}"),
            Self::Json(error) => write!(formatter, "json error: {error}"),
            Self::Invalid(message) => write!(formatter, "invalid store input: {message}"),
            Self::AuditChainBroken => write!(formatter, "audit hash chain is broken"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[cfg(test)]
mod tests;
