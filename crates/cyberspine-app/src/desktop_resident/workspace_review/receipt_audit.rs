//! Execution results in the existing approval database's audit chain.
use super::proactivity::Feedback;
use cyberspine_agent::Error;
use cyberspine_ipc::{
    ActionReceipt, ApprovalFailure, DismissalActionKind, ExecutionFailure, JUDGEMENT_HISTORY_LIMIT,
    JudgementRound, MAX_ACTION_RECEIPTS,
};
use cyberspine_policy::{ACTION_OPEN_WORKSPACE, hex_digest};
use cyberspine_store::approvals::{Ledger, Record, Transition};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{
    io::{Write, stderr},
    path::Path,
    time::Duration,
};

const EXECUTED: &str = "action_executed";
const FAILED: &str = "action_failed";
const SKIPPED: &str = "action_skipped";
const ACTOR: &str = "agent";
const CHECKPOINT: &str = "workspace_receipt_checkpoint_v1";

pub(super) struct ReceiptAudit {
    approvals: Ledger,
    connection: Connection,
    pending: Option<(u128, ActionReceipt)>,
    legacy_blocked_until: Option<i64>,
}

impl ReceiptAudit {
    pub(super) fn open(path: &Path) -> Result<Self, Error> {
        let approvals = Ledger::open(path).map_err(|_| Error::Unavailable)?;
        let records = approvals.records().map_err(|_| Error::Unavailable)?;
        let mut connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|_| Error::Unavailable)?;
        connection
            .busy_timeout(Duration::from_millis(250))
            .map_err(|_| Error::Unavailable)?;
        connection
            .execute_batch(
                "PRAGMA synchronous = FULL;
                 CREATE TABLE IF NOT EXISTS judgement_rounds (
                     seq INTEGER PRIMARY KEY,
                     round_id TEXT NOT NULL UNIQUE,
                     round_json TEXT NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS workspace_suggestion_feedback (
                     scope TEXT PRIMARY KEY,
                     until_ms INTEGER NOT NULL,
                     rejected INTEGER
                 );",
            )
            .map_err(|_| Error::Unavailable)?;
        let migration = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::Unavailable)?;
        let has_reason: bool = migration
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('workspace_suggestion_feedback') WHERE name = 'rejected')",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Error::Unavailable)?;
        if !has_reason {
            migration
                .execute(
                    "ALTER TABLE workspace_suggestion_feedback ADD COLUMN rejected INTEGER",
                    [],
                )
                .map_err(|_| Error::Unavailable)?;
        }
        migration.commit().map_err(|_| Error::Unavailable)?;
        Ok(Self {
            approvals,
            connection,
            pending: None,
            legacy_blocked_until: legacy_blocked_until(&records),
        })
    }

    pub(super) fn write_judgement(&mut self, round: &JudgementRound) -> Result<(), Error> {
        let unavailable = |_| Error::Unavailable;
        let body = serde_json::to_string(round).map_err(|_| Error::Unavailable)?;
        let tx = self.connection.transaction().map_err(unavailable)?;
        tx.execute(
            "INSERT INTO judgement_rounds (round_id, round_json) VALUES (?1, ?2)
             ON CONFLICT(round_id) DO UPDATE SET round_json=excluded.round_json",
            params![round.id.to_string(), body],
        )
        .map_err(unavailable)?;
        tx.execute(
            "DELETE FROM judgement_rounds WHERE seq IN (
                 SELECT seq FROM judgement_rounds ORDER BY seq DESC LIMIT -1 OFFSET ?1
             )",
            [JUDGEMENT_HISTORY_LIMIT as i64],
        )
        .map_err(unavailable)?;
        tx.commit().map_err(unavailable)
    }

    pub(super) fn read_judgements(&self, limit: usize) -> Result<Vec<JudgementRound>, Error> {
        let unavailable = |_| Error::Unavailable;
        let mut query = self
            .connection
            .prepare("SELECT round_json FROM judgement_rounds ORDER BY seq DESC LIMIT ?1")
            .map_err(unavailable)?;
        let rows = query
            .query_map([limit as i64], |row| row.get::<_, String>(0))
            .map_err(unavailable)?;
        rows.map(|row| {
            serde_json::from_str(&row.map_err(unavailable)?).map_err(|_| Error::Unavailable)
        })
        .collect()
    }

    pub(super) fn suggestion_feedback(
        &self,
        scope: &str,
        legacy_scope: &str,
    ) -> Result<Option<Feedback>, Error> {
        self.connection
            .query_row(
                "SELECT until_ms, rejected FROM workspace_suggestion_feedback
                 WHERE scope IN (?1, ?2) ORDER BY until_ms DESC LIMIT 1",
                params![scope, legacy_scope],
                |row| {
                    Ok(Feedback {
                        until_ms: row.get(0)?,
                        rejected: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(|_| Error::Unavailable)
    }

    pub(super) fn write_suggestion_feedback(
        &mut self,
        scope: &str,
        at_ms: i64,
        feedback: Feedback,
        timed_out: bool,
    ) -> Result<bool, Error> {
        let unavailable = |_| Error::Unavailable;
        let transaction = self.connection.transaction().map_err(unavailable)?;
        transaction
            .execute(
                "DELETE FROM workspace_suggestion_feedback WHERE until_ms <= ?1",
                [at_ms],
            )
            .map_err(unavailable)?;
        let written = transaction
            .execute(
                "INSERT INTO workspace_suggestion_feedback (scope, until_ms, rejected) VALUES (?1, ?2, ?3)
                 ON CONFLICT(scope) DO UPDATE SET until_ms = excluded.until_ms, rejected = excluded.rejected
                 WHERE NOT ?4 OR until_ms <= ?5",
                params![scope, feedback.until_ms, feedback.rejected, timed_out, at_ms],
            )
            .map_err(unavailable)?;
        transaction.commit().map_err(unavailable)?;
        Ok(written != 0)
    }

    pub(super) fn legacy_scope_busy(&self, now: i64) -> bool {
        self.legacy_blocked_until.is_some_and(|until| now < until)
    }

    pub(super) fn inactive_proposal(
        &self,
        id: u128,
        now: i64,
    ) -> Result<ApprovalFailure, ApprovalFailure> {
        let records = self
            .approvals
            .records()
            .map_err(|_| ApprovalFailure::Unavailable)?;
        let mut proposal = records.iter().filter(|record| record.id == id);
        let Some(first) = proposal.next() else {
            return Ok(ApprovalFailure::UnknownProposal);
        };
        let Transition::Proposed { expires_at_ms, .. } = first.metadata.transition else {
            return Err(ApprovalFailure::Unavailable);
        };
        let latest = proposal.next_back().unwrap_or(first);
        Ok(match latest.metadata.transition {
            Transition::Expired => ApprovalFailure::ExpiredProposal,
            Transition::Proposed { .. } | Transition::Pending { .. } if now >= expires_at_ms => {
                ApprovalFailure::ExpiredProposal
            }
            _ => ApprovalFailure::ClosedProposal,
        })
    }

    pub(super) fn record(
        &mut self,
        id: u128,
        receipt: ActionReceipt,
    ) -> Result<(), ApprovalFailure> {
        self.pending = Some((id, receipt));
        let persisted = self.flush();
        let writeback = if persisted.is_ok() {
            "recorded"
        } else {
            "unavailable"
        };
        let mut log = stderr().lock();
        match receipt.result {
            Ok(()) => {
                let _ = writeln!(
                    log,
                    "action={EXECUTED} kind={ACTION_OPEN_WORKSPACE} receipt={writeback} proposal={id}"
                );
            }
            Err(reason) => {
                let event = match reason {
                    ExecutionFailure::Ignored | ExecutionFailure::TimedOut => SKIPPED,
                    _ => FAILED,
                };
                let _ = writeln!(
                    log,
                    "action={event} kind={ACTION_OPEN_WORKSPACE} reason={} receipt={writeback} proposal={id}",
                    reason.tag()
                );
            }
        }
        persisted
    }

    pub(super) fn prepare(&mut self) -> Result<(), ApprovalFailure> {
        self.flush()?;
        let tx = self
            .connection
            .transaction()
            .map_err(|_| ApprovalFailure::ReceiptUnavailable)?;
        receipt_head(&tx).map_err(|_| ApprovalFailure::ReceiptUnavailable)?;
        Ok(())
    }

    pub(super) fn flush(&mut self) -> Result<(), ApprovalFailure> {
        let Some((id, receipt)) = self.pending else {
            return Ok(());
        };
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ApprovalFailure::ReceiptUnavailable)?;
        // With the writer lock held, the approval ledger verifies the same committed
        // audit chain and approval checkpoint that this transaction will extend.
        let history = self
            .approvals
            .records()
            .map_err(|_| ApprovalFailure::ReceiptUnavailable)?;
        let kind = receipt.action_kind.as_str();
        let subject = id.to_string();
        let (event, reason) = match receipt.result {
            Ok(()) => (EXECUTED, serde_json::Value::Null),
            Err(reason @ (ExecutionFailure::Ignored | ExecutionFailure::TimedOut)) => {
                (SKIPPED, serde_json::Value::String(reason.tag().into()))
            }
            Err(reason) => (FAILED, serde_json::Value::String(reason.tag().into())),
        };
        let detail = serde_json::json!({ "kind": kind, "reason": reason }).to_string();
        if !history.iter().any(|record| {
            record.id == id
                && match receipt.result {
                    Err(ExecutionFailure::Ignored) => {
                        matches!(record.metadata.transition, Transition::Dismissed { .. })
                    }
                    Err(ExecutionFailure::TimedOut) => {
                        matches!(record.metadata.transition, Transition::Expired)
                    }
                    _ => matches!(record.metadata.transition, Transition::Approved),
                }
        }) {
            return Err(ApprovalFailure::ReceiptUnavailable);
        }
        let latest = receipt_head(&tx).map_err(|_| ApprovalFailure::ReceiptUnavailable)?;
        // Handle retries following an ambiguous commit without recording twice.
        if let Some((at_ms, last_subject, last_event, last_detail, _)) = latest
            && last_subject == subject
        {
            if at_ms != receipt.at_ms || last_event != event || last_detail != detail {
                return Err(ApprovalFailure::ReceiptUnavailable);
            }
            self.pending = None;
            return Ok(());
        }
        append_receipt(&tx, receipt.at_ms, event, &subject, &detail)
            .and_then(|()| tx.commit())
            .map_err(|_| ApprovalFailure::ReceiptUnavailable)?;
        self.pending = None;
        Ok(())
    }

    pub(super) fn recent(&mut self) -> Result<Vec<ActionReceipt>, ApprovalFailure> {
        self.flush()?;
        let unavailable = |_| ApprovalFailure::Unavailable;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(unavailable)?;
        self.approvals
            .records()
            .map_err(|_| ApprovalFailure::Unavailable)?;
        receipt_head(&tx).map_err(unavailable)?;
        let mut query = tx
            .prepare(
                "SELECT created_at_ms, subject, action, detail_json FROM audit
             WHERE actor=?1 AND action IN (?2, ?3, ?4) ORDER BY id DESC LIMIT ?5",
            )
            .map_err(unavailable)?;
        let rows = query
            .query_map(
                params![ACTOR, EXECUTED, FAILED, SKIPPED, MAX_ACTION_RECEIPTS as i64],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(unavailable)?;
        rows.map(|row| {
            let (at_ms, subject, event, detail) = row.map_err(unavailable)?;
            decode_receipt(at_ms, &subject, &event, &detail).ok_or(ApprovalFailure::Unavailable)
        })
        .collect()
    }
}

type ReceiptHead = (i64, String, String, String, String);

fn receipt_head(tx: &Transaction<'_>) -> rusqlite::Result<Option<ReceiptHead>> {
    let latest: Option<ReceiptHead> = tx
        .query_row(
            "SELECT created_at_ms, subject, action, detail_json, hash FROM audit
         WHERE actor=?1 AND action IN (?2, ?3, ?4) ORDER BY id DESC LIMIT 1",
            params![ACTOR, EXECUTED, FAILED, SKIPPED],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let expected: Option<String> = tx
        .query_row(
            "SELECT value FROM schema_meta WHERE key=?1",
            [CHECKPOINT],
            |row| row.get(0),
        )
        .optional()?;
    if latest.as_ref().map(|row| &row.4) != expected.as_ref() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(latest)
}

fn append_receipt(
    tx: &Transaction<'_>,
    at_ms: i64,
    event: &str,
    subject: &str,
    detail: &str,
) -> rusqlite::Result<()> {
    // Match Store's audit encoding. Store's approval ledger verifies these rows
    // through its ordinary chain verifier on every subsequent review operation.
    let previous: String = tx.query_row(
        "SELECT hash FROM audit ORDER BY id DESC LIMIT 1",
        [],
        |row| row.get(0),
    )?;
    let material = format!("{previous}\n{at_ms}\n{ACTOR}\n{event}\n{subject}\n{detail}");
    let hash = hex_digest(material.as_bytes());
    let appended = tx.execute(
        "INSERT INTO audit (created_at_ms, actor, action, subject, detail_json, previous_hash, hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![at_ms, ACTOR, event, subject, detail, previous, hash],
    )?;
    let checkpointed = tx.execute(
        "INSERT INTO schema_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![CHECKPOINT, hash],
    )?;
    if appended != 1 || checkpointed != 1 {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(())
}

fn decode_receipt(at_ms: i64, subject: &str, event: &str, detail: &str) -> Option<ActionReceipt> {
    let detail: serde_json::Value = serde_json::from_str(detail).ok()?;
    let fields = detail.as_object()?;
    if fields.len() != 2 || fields.get("kind")?.as_str()? != ACTION_OPEN_WORKSPACE {
        return None;
    }
    let reason = fields.get("reason")?;
    let result = match event {
        EXECUTED if reason.is_null() => Ok(()),
        FAILED | SKIPPED => {
            let failure = serde_json::from_value::<ExecutionFailure>(reason.clone()).ok()?;
            if (event == SKIPPED)
                != matches!(
                    failure,
                    ExecutionFailure::Ignored | ExecutionFailure::TimedOut
                )
            {
                return None;
            }
            Err(failure)
        }
        _ => return None,
    };
    Some(ActionReceipt {
        proposal_id: subject.parse::<std::num::NonZeroU128>().ok()?.get(),
        action_kind: DismissalActionKind::OpenWorkspace,
        at_ms,
        result,
    })
}

/// Keep the last live review or cooldown for the task 136 placeholder scope on upgrade.
fn legacy_blocked_until(records: &[Record]) -> Option<i64> {
    let legacy_scope = hex_digest(b"workspace/v1\0unresolved-workspace\0review-only");
    let proposal = records.iter().rev().find(|record| {
        matches!(
            &record.metadata.transition,
            Transition::Proposed { scope_hash, .. } if scope_hash == &legacy_scope
        )
    })?;
    let last = records
        .iter()
        .rev()
        .find(|record| record.id == proposal.id)?;
    match last.metadata.transition {
        Transition::Rejected { until_ms } | Transition::Dismissed { until_ms } => Some(until_ms),
        Transition::Consumed | Transition::Expired => None,
        _ => match proposal.metadata.transition {
            Transition::Proposed { expires_at_ms, .. } => Some(expires_at_ms),
            _ => None,
        },
    }
}
