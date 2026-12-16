//! Trusted agent storage for payload-free approval transitions.
use super::*;
use rusqlite::{Transaction, TransactionBehavior};

pub(super) const ACTION: &str = "workspace_approval_v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    LocalMind,
    TopBrain,
    PluginReflex,
    McpClient,
}

impl Source {
    pub fn tag(self) -> &'static str {
        match self {
            Self::LocalMind => "local_mind",
            Self::TopBrain => "top_brain",
            Self::PluginReflex => "plugin_reflex",
            Self::McpClient => "mcp_client",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Transition {
    Proposed {
        source: Source,
        scope_hash: String,
        expires_at_ms: i64,
    },
    Pending {
        nonce_hash: String,
        binding_hash: String,
    },
    Approved,
    Rejected {
        until_ms: i64,
    },
    Dismissed {
        until_ms: i64,
    },
    Consumed,
    Expired,
}

impl Transition {
    fn actor(&self) -> &'static str {
        match self {
            Self::Proposed { source, .. } => source.tag(),
            Self::Approved | Self::Rejected { .. } | Self::Dismissed { .. } => "native_user",
            _ => "agent",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Metadata {
    pub proposal_hash: String,
    #[serde(flatten)]
    pub transition: Transition,
}

impl Metadata {
    fn validate(&self) -> Result<(), StoreError> {
        fn digest(s: &str) -> bool {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        }
        let valid = match &self.transition {
            Transition::Proposed { scope_hash, .. } => digest(scope_hash),
            Transition::Pending {
                nonce_hash,
                binding_hash,
            } => digest(nonce_hash) && digest(binding_hash),
            _ => true,
        };
        if valid && digest(&self.proposal_hash) {
            Ok(())
        } else {
            Err(StoreError::Invalid("invalid approval digest".into()))
        }
    }
}

pub struct Record {
    pub id: u128,
    pub at_ms: i64,
    pub metadata: Metadata,
}

/// Multiple handles can share an approval ledger. The resident Store opener
/// retains its exclusive locking contract.
pub struct Ledger(Store);

impl Ledger {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Store::open_file(path.as_ref(), false).map(Self)
    }

    pub fn in_memory() -> Result<Self, StoreError> {
        Store::open_in_memory().map(Self)
    }

    fn history(tx: &Transaction<'_>) -> Result<(Vec<Record>, Option<i64>), StoreError> {
        Store::verify_chain(tx)?;
        let mut stmt = tx.prepare(
            "SELECT subject,created_at_ms,actor,detail_json,hash FROM audit WHERE action=?1 ORDER BY id"
        )?;
        let mut rows = stmt.query([ACTION])?;
        let mut records = Vec::new();
        let mut head = GENESIS_HASH.to_owned();
        while let Some(row) = rows.next()? {
            let metadata: Metadata = serde_json::from_str(&row.get::<_, String>(3)?)?;
            metadata.validate()?;
            if metadata.transition.actor() != row.get::<_, String>(2)? {
                return Err(StoreError::AuditChainBroken);
            }
            records.push(Record {
                id: row
                    .get::<_, String>(0)?
                    .parse()
                    .map_err(|_| StoreError::AuditChainBroken)?,
                at_ms: row.get(1)?,
                metadata,
            });
            head = row.get(4)?;
        }
        let checkpoint: Option<String> = tx
            .query_row(
                "SELECT value FROM schema_meta WHERE key='approval_checkpoint_v1'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let (last, expected): (Option<i64>, String) = match checkpoint {
            Some(value) => serde_json::from_str(&value)?,
            None => (None, GENESIS_HASH.to_owned()),
        };
        if head != expected || records.last().is_some_and(|r| Some(r.at_ms) > last) {
            return Err(StoreError::AuditChainBroken);
        }
        Ok((records, last))
    }

    pub fn records(&self) -> Result<Vec<Record>, StoreError> {
        let tx = self.0.connection.unchecked_transaction()?;
        Ok(Self::history(&tx)?.0)
    }

    /// Hold the writer lock from verified replay through commit. A domain
    /// error may still have expiry records, so it travels inside T.
    pub fn update<T>(
        &mut self,
        now: i64,
        command: impl FnOnce(&[Record], Option<i64>, &mut Vec<Record>) -> T,
    ) -> Result<T, StoreError> {
        let tx = self
            .0
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (history, last) = Self::history(&tx)?;
        let mut changes = Vec::new();
        let result = command(&history, last, &mut changes);
        if last.is_some_and(|t| now < t) {
            if !changes.is_empty() {
                return Err(StoreError::Invalid("approval clock rollback".into()));
            }
            return Ok(result);
        }
        for record in changes {
            if record.at_ms != now {
                return Err(StoreError::Invalid("approval timestamp mismatch".into()));
            }
            record.metadata.validate()?;
            Store::write_audit(
                &tx,
                now,
                record.metadata.transition.actor(),
                ACTION,
                &record.id.to_string(),
                serde_json::to_value(&record.metadata)?,
            )?;
        }
        let head: String = tx
            .query_row(
                "SELECT hash FROM audit WHERE action=?1 ORDER BY id DESC LIMIT 1",
                [ACTION],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| GENESIS_HASH.to_owned());
        let written = tx.execute(
            "INSERT INTO schema_meta(key,value) VALUES('approval_checkpoint_v1',?1)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [serde_json::to_string(&(now, head))?],
        )?;
        if written != 1 {
            return Err(StoreError::AuditChainBroken);
        }
        tx.commit()?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposal() -> Record {
        Record {
            id: u128::MAX,
            at_ms: 5,
            metadata: Metadata {
                proposal_hash: hex_digest(&Sha256::digest(b"private proposal")),
                transition: Transition::Proposed {
                    source: Source::LocalMind,
                    scope_hash: hex_digest(&Sha256::digest(b"private target")),
                    expires_at_ms: 100,
                },
            },
        }
    }

    #[test]
    fn checkpoint_failure_rolls_back_audit_and_withholds_result() {
        let mut ledger = Ledger::in_memory().unwrap();
        ledger
            .0
            .connection
            .execute_batch(
                "CREATE TRIGGER fail_checkpoint BEFORE INSERT ON schema_meta
             BEGIN SELECT RAISE(ABORT,'checkpoint failed'); END;",
            )
            .unwrap();
        let result = ledger.update(5, |_, _, changes| {
            changes.push(proposal());
            true
        });
        assert!(matches!(result, Err(StoreError::Sqlite(_))));
        assert_eq!(ledger.0.verify_audit_chain().unwrap(), 0);
        assert!(ledger.records().unwrap().is_empty());
    }

    #[test]
    fn reserved_action_and_invalid_metadata_cannot_inject_history() {
        let mut ledger = Ledger::in_memory().unwrap();
        assert!(
            ledger
                .0
                .append_audit(5, "agent", ACTION, "1", Value::Null)
                .is_err()
        );
        let mut bad = proposal();
        bad.metadata.proposal_hash = "private target".into();
        assert!(ledger.update(5, |_, _, changes| changes.push(bad)).is_err());
        assert!(ledger.records().unwrap().is_empty());
    }

    #[test]
    fn altered_or_truncated_audit_blocks_commands() {
        for sql in ["UPDATE audit SET actor='other'", "DELETE FROM audit"] {
            let mut ledger = Ledger::in_memory().unwrap();
            ledger
                .update(5, |_, _, changes| changes.push(proposal()))
                .unwrap();
            let (actor, subject, detail): (String, String, String) = ledger
                .0
                .connection
                .query_row("SELECT actor,subject,detail_json FROM audit", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .unwrap();
            assert_eq!(actor, "local_mind");
            assert_eq!(subject, u128::MAX.to_string());
            assert!(!detail.contains("private"));
            assert_eq!(ledger.records().unwrap().len(), 1);
            ledger.0.connection.execute(sql, []).unwrap();
            assert!(matches!(
                ledger.update(6, |_, _, _| panic!("unverified history")),
                Err(StoreError::AuditChainBroken)
            ));
        }
    }
}
