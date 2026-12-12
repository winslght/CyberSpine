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
        let connection = Connection::open(path)?;
        let mut store = Self { connection };
        store.configure_file_database()?;
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let connection = Connection::open_in_memory()?;
        let mut store = Self { connection };
        store.migrate()?;
        Ok(store)
    }

    fn configure_file_database(&mut self) -> Result<(), StoreError> {
        self.connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )?;
        Ok(())
    }

    fn migrate(&mut self) -> Result<(), StoreError> {
        self.connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS current_state (
                source TEXT NOT NULL,
                kind TEXT NOT NULL,
                fact_id TEXT NOT NULL,
                observed_at_ms INTEGER NOT NULL,
                valid_until_ms INTEGER,
                privacy TEXT NOT NULL,
                availability TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                PRIMARY KEY (source, kind)
             );
             CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                fact_id TEXT NOT NULL UNIQUE,
                source TEXT NOT NULL,
                kind TEXT NOT NULL,
                observed_at_ms INTEGER NOT NULL,
                valid_until_ms INTEGER,
                privacy TEXT NOT NULL,
                availability TEXT NOT NULL,
                dedupe_key TEXT,
                payload_json TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS events_observed_idx
                ON events (observed_at_ms DESC);
             CREATE INDEX IF NOT EXISTS events_source_kind_idx
                ON events (source, kind, observed_at_ms DESC);
             CREATE TABLE IF NOT EXISTS audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                created_at_ms INTEGER NOT NULL,
                actor TEXT NOT NULL,
                action TEXT NOT NULL,
                subject TEXT NOT NULL,
                detail_json TEXT NOT NULL,
                previous_hash TEXT NOT NULL,
                hash TEXT NOT NULL UNIQUE
             );
             INSERT INTO schema_meta (key, value) VALUES ('schema_version', '1')
                ON CONFLICT(key) DO NOTHING;",
        )?;
        Ok(())
    }

    pub fn append_fact(&mut self, fact: &Fact) -> Result<bool, StoreError> {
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

        if inserted > 0 {
            transaction.execute(
                "INSERT INTO current_state (
                    source, kind, fact_id, observed_at_ms, valid_until_ms,
                    privacy, availability, payload_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(source, kind) DO UPDATE SET
                    fact_id = excluded.fact_id,
                    observed_at_ms = excluded.observed_at_ms,
                    valid_until_ms = excluded.valid_until_ms,
                    privacy = excluded.privacy,
                    availability = excluded.availability,
                    payload_json = excluded.payload_json
                 WHERE excluded.observed_at_ms >= current_state.observed_at_ms",
                params![
                    fact.source,
                    fact.kind,
                    fact.id,
                    fact.observed_at_ms,
                    fact.valid_until_ms,
                    privacy,
                    availability,
                    payload_json,
                ],
            )?;
        }
        transaction.commit()?;
        Ok(inserted > 0)
    }

    pub fn recent_facts(&self, limit: usize) -> Result<Vec<Fact>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT fact_id, source, kind, observed_at_ms, valid_until_ms,
                    privacy, availability, dedupe_key, payload_json
             FROM events
             ORDER BY observed_at_ms DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit as i64], |row| {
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
        let transaction = self.connection.transaction()?;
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
        transaction.execute(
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
        let id = transaction.last_insert_rowid();
        transaction.commit()?;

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
        let mut statement = self.connection.prepare(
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

    pub fn prune_events_before(&mut self, cutoff_ms: TimestampMs) -> Result<usize, StoreError> {
        Ok(self.connection.execute(
            "DELETE FROM events WHERE observed_at_ms < ?1",
            params![cutoff_ms],
        )?)
    }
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
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    Invalid(String),
    AuditChainBroken,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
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
mod tests {
    use super::*;
    use cyberspine_core::{Availability, PrivacyLevel};
    use serde_json::json;

    fn fact(id: &str, observed_at_ms: i64) -> Fact {
        Fact {
            id: id.into(),
            source: "peripheral.window.foreground".into(),
            kind: "foreground_app".into(),
            observed_at_ms,
            valid_until_ms: Some(observed_at_ms + 10_000),
            privacy: PrivacyLevel::Internal,
            availability: Availability::Observed,
            dedupe_key: Some("Code.exe".into()),
            payload: json!({"app": "Code.exe"}),
        }
    }

    #[test]
    fn append_fact_is_idempotent_and_recent_first() {
        let mut store = Store::open_in_memory().unwrap();
        assert!(store.append_fact(&fact("fact-1", 100)).unwrap());
        assert!(!store.append_fact(&fact("fact-1", 100)).unwrap());
        assert!(store.append_fact(&fact("fact-2", 200)).unwrap());

        let recent = store.recent_facts(10).unwrap();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].id, "fact-2");
    }

    #[test]
    fn audit_chain_verifies() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .append_audit(
                100,
                "codex",
                "context.read",
                "snapshot",
                json!({"facts": 2}),
            )
            .unwrap();
        store
            .append_audit(
                200,
                "user",
                "proposal.approved",
                "proposal-1",
                json!({"decision": "approved"}),
            )
            .unwrap();
        assert_eq!(store.verify_audit_chain().unwrap(), 2);
    }

    #[test]
    fn prune_removes_old_events_only() {
        let mut store = Store::open_in_memory().unwrap();
        store.append_fact(&fact("fact-1", 100)).unwrap();
        store.append_fact(&fact("fact-2", 200)).unwrap();
        assert_eq!(store.prune_events_before(150).unwrap(), 1);
        assert_eq!(store.recent_facts(10).unwrap()[0].id, "fact-2");
    }
}
