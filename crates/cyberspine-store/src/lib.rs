//! SQLite state, event, and audit ledger.
//!
//! The store is deliberately boring: explicit tables, explicit migrations,
//! WAL for file databases, append-only events/audit, and a SHA-256 audit hash
//! chain. Derived context can be recomputed; raw ledger rows are not rewritten.

use cyberspine_core::{Fact, TimestampMs};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub mod approvals;
mod backup;
pub use backup::BackupReceipt;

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
        connection.busy_timeout(std::time::Duration::from_millis(250))?;
        if exclusive {
            connection.execute_batch("PRAGMA locking_mode = EXCLUSIVE;")?;
        }
        let mode: String = connection.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(StoreError::Invalid("WAL unavailable".into()));
        }
        if exclusive {
            connection.execute_batch("PRAGMA synchronous = NORMAL;")?;
        } else {
            connection.execute_batch("PRAGMA synchronous = FULL;")?;
        }
        Self::initialize(connection)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::initialize(Connection::open_in_memory()?)
    }

    fn initialize(mut connection: Connection) -> Result<Self, StoreError> {
        connection.execute_batch("PRAGMA foreign_keys = ON;")?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let empty: bool =
            tx.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                r.get(0)
            })?;
        if empty {
            tx.execute_batch(include_str!("v1.sql"))?;
        }
        match schema_version(&tx)?.as_str() {
            "1" => tx.execute_batch(include_str!("v2.sql"))?,
            "2" => (),
            version => return Err(StoreError::UnsupportedSchema(version.into())),
        }
        tx.commit()?;
        Ok(Self { connection })
    }

    pub fn append_fact(&mut self, fact: &Fact) -> Result<bool, StoreError> {
        self.insert_fact(fact, None)
    }

    /// Commit a new event, its head update and a payload-free audit record together.
    pub fn append_audited_fact(
        &mut self,
        fact: &Fact,
        now: TimestampMs,
    ) -> Result<bool, StoreError> {
        self.insert_fact(fact, Some(now))
    }

    fn insert_fact(
        &mut self,
        fact: &Fact,
        audit_at: Option<TimestampMs>,
    ) -> Result<bool, StoreError> {
        fact.validate()
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let payload_json = serde_json::to_string(&fact.payload)?;
        let privacy = enum_name(&fact.privacy)?;
        let availability = enum_name(&fact.availability)?;

        let transaction = self.connection.transaction()?;
        let inserted = transaction.execute(
            "INSERT INTO events (
                fact_id, source, kind, observed_at_ms, valid_until_ms,
                privacy, availability, dedupe_key, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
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
            ],
        )?;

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
             FROM events ORDER BY observed_at_ms DESC, id DESC LIMIT ?1",
            limit as i64,
        )
    }

    /// Read live heads only. Never fall back to an older event after expiry.
    pub fn current_facts(&self, now: TimestampMs) -> Result<Vec<Fact>, StoreError> {
        self.read_facts(
            "SELECT e.fact_id, e.source, e.kind, e.observed_at_ms, e.valid_until_ms,
                    e.privacy, e.availability, e.dedupe_key, e.payload_json
             FROM current_state s JOIN events e ON e.id = s.event_id
             WHERE e.observed_at_ms <= ?1 AND (e.valid_until_ms IS NULL OR e.valid_until_ms > ?1)",
            now,
        )
    }

    pub fn clear_current_source(&mut self, source: &str) -> Result<(), StoreError> {
        self.connection
            .execute("DELETE FROM current_state WHERE source = ?1", [source])?;
        Ok(())
    }

    fn read_facts(&self, sql: &str, parameter: i64) -> Result<Vec<Fact>, StoreError> {
        let mut statement = self.connection.prepare(sql)?;
        let rows = statement.query_map([parameter], |row| {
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
            facts.push(Fact {
                id,
                source,
                kind,
                observed_at_ms,
                valid_until_ms,
                privacy: serde_json::from_value(Value::String(privacy))?,
                availability: serde_json::from_value(Value::String(availability))?,
                dedupe_key,
                payload: serde_json::from_str(&payload_json)?,
            });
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
        if action == approvals::ACTION {
            return Err(StoreError::Invalid("reserved approval action".into()));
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
        Self::verify_chain(&self.connection)
    }

    fn verify_chain(connection: &Connection) -> Result<usize, StoreError> {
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
            expected_previous = hash;
            count += 1;
        }
        Ok(count)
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
                "SELECT e.fact_id FROM current_state s JOIN events e ON e.id = s.event_id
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
            "SELECT e.fact_id FROM event_search JOIN events e ON e.id = event_search.rowid
             WHERE event_search MATCH ?1 ORDER BY e.observed_at_ms DESC, e.id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![query, limit], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn prune_events_before(&mut self, cutoff_ms: TimestampMs) -> Result<usize, StoreError> {
        Ok(self
            .connection
            .execute("DELETE FROM events WHERE observed_at_ms < ?1", [cutoff_ms])?)
    }

    pub fn retain(&mut self, now_ms: TimestampMs, policy: Retention) -> Result<usize, StoreError> {
        let tx = self.connection.transaction()?;
        let mut removed = tx.execute(
            "DELETE FROM events WHERE observed_at_ms < ?1",
            [now_ms.saturating_sub_unsigned(policy.max_age_ms)],
        )?;
        for (privacy, cap) in [
            ("public", policy.public),
            ("internal", policy.internal),
            ("sensitive", policy.sensitive),
            ("restricted", policy.restricted),
        ] {
            removed += tx.execute(
                "DELETE FROM events WHERE id IN (
                    SELECT id FROM events WHERE privacy = ?1
                    ORDER BY observed_at_ms DESC, id DESC LIMIT -1 OFFSET ?2
                )",
                params![privacy, cap],
            )?;
        }
        tx.execute(
            "DELETE FROM current_state WHERE event_id IN
                    (SELECT id FROM events WHERE valid_until_ms <= ?1)",
            [now_ms],
        )?;
        tx.commit()?;
        Ok(removed)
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
            Self::InvalidBackup => write!(formatter, "backup verification failed"),
            Self::UnsupportedSchema(version) => write!(
                formatter,
                "unsupported ledger schema {version}, expected v1 or v2, downgrade refused"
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
