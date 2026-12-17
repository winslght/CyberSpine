use super::{CHECKPOINT_MS, MAX_CLOSED_RETRIES, SampleTime};
use cyberspine_ipc::today::history::{ActivityRange, GapReason, MAX_HISTORY_SEGMENTS};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::collections::VecDeque;

const MAX_LIVE_GAPS: usize = 4_096;

// The position is stored in SQLite. Append new reasons to keep existing codes valid.
const REASONS: [GapReason; 12] = [
    GapReason::Locked,
    GapReason::Idle,
    GapReason::Paused,
    GapReason::ForegroundDisabled,
    GapReason::ResidentStopped,
    GapReason::ShortApp,
    GapReason::WriteFailed,
    GapReason::ForegroundUnavailable,
    GapReason::SessionUnavailable,
    GapReason::PollFailed,
    GapReason::SamplingInterrupted,
    GapReason::MissingEvidence,
];

#[derive(Clone, Copy)]
pub(super) struct Gap {
    pub range: ActivityRange,
    pub reason: GapReason,
}

impl Gap {
    pub fn priority(self) -> u8 {
        match self.reason {
            GapReason::ShortApp | GapReason::WriteFailed | GapReason::WritePending => 2,
            GapReason::SamplingInterrupted | GapReason::MissingEvidence => 0,
            _ => 1,
        }
    }

    fn save(self, db: &Connection) -> rusqlite::Result<()> {
        let code = REASONS
            .iter()
            .position(|&reason| reason == self.reason)
            .ok_or(rusqlite::Error::InvalidQuery)?;
        db.execute(
            "INSERT INTO activity_gaps (start_ms, end_ms, reason) VALUES (?1, ?2, ?3)
             ON CONFLICT(start_ms, reason) DO UPDATE SET end_ms = MAX(end_ms, excluded.end_ms)",
            params![self.range.start_ms, self.range.end_ms, code as i64],
        )?;
        Ok(())
    }
}

pub(super) struct Journal {
    persistent: bool,
    previous: Option<(SampleTime, Option<GapReason>)>,
    open: Option<Gap>,
    saved_end: Option<i64>,
    pending: VecDeque<Gap>,
    reported_failure: bool,
}

impl Journal {
    pub fn new(persistent: bool, previous_stop: Option<Gap>) -> Self {
        Self {
            persistent,
            previous: None,
            open: None,
            saved_end: None,
            pending: previous_stop.into_iter().collect(),
            reported_failure: false,
        }
    }

    pub fn prepare(
        tx: &Transaction<'_>,
        start_ms: i64,
        retained_from: i64,
        persistent: bool,
    ) -> rusqlite::Result<Option<Gap>> {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS activity_gaps (
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL CHECK (end_ms > start_ms),
                reason INTEGER NOT NULL,
                PRIMARY KEY (start_ms, reason)
            );
            CREATE INDEX IF NOT EXISTS activity_gaps_end ON activity_gaps(end_ms);
            CREATE TABLE IF NOT EXISTS activity_stop (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                at_ms INTEGER NOT NULL
            );",
        )?;
        let last_stop: Option<i64> = tx
            .query_row("SELECT at_ms FROM activity_stop WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        let stop = last_stop
            .map(|at_ms| at_ms.max(retained_from))
            .filter(|&at_ms| at_ms < start_ms)
            .map(|at_ms| Gap {
                range: ActivityRange {
                    start_ms: at_ms,
                    end_ms: start_ms,
                },
                reason: GapReason::ResidentStopped,
            });
        if persistent && let Some(stop) = stop {
            stop.save(tx)?;
        }
        tx.execute("DELETE FROM activity_stop", [])?;
        Self::prune(tx, retained_from)?;
        Ok(stop.filter(|_| !persistent))
    }

    pub fn prune(db: &Connection, retained_from: i64) -> rusqlite::Result<()> {
        db.execute(
            "DELETE FROM activity_gaps WHERE end_ms <= ?1",
            [retained_from],
        )?;
        Ok(())
    }

    pub fn last_sample(&self) -> Option<i64> {
        self.previous.map(|(sample, _)| sample.at)
    }

    pub fn observe(&mut self, db: &Connection, sample: SampleTime, reason: Option<GapReason>) {
        self.flush_pending(db);
        if let Some((previous, prior_reason)) = self.previous {
            let evidence = if sample.adjacent(previous) {
                prior_reason
            } else if sample.at > previous.at {
                Some(GapReason::SamplingInterrupted)
            } else {
                None
            };
            if let Some(evidence) = evidence {
                self.add(db, previous.at, sample.at, evidence);
            } else {
                self.finish_open(db);
            }
        }
        self.previous = Some((sample, reason));
    }

    pub fn add(&mut self, db: &Connection, start_ms: i64, end_ms: i64, reason: GapReason) {
        if start_ms >= end_ms {
            return;
        }
        if let Some(gap) = &mut self.open
            && gap.reason == reason
            && gap.range.end_ms == start_ms
        {
            gap.range.end_ms = end_ms;
        } else {
            self.finish_open(db);
            self.open = Some(Gap {
                range: ActivityRange { start_ms, end_ms },
                reason,
            });
        }
        let gap = self.open.expect("the observation opened a gap");
        if self.persistent
            && end_ms.saturating_sub(self.saved_end.unwrap_or(gap.range.start_ms)) >= CHECKPOINT_MS
            && self.pending.is_empty()
        {
            if gap.save(db).is_ok() {
                self.saved_end = Some(end_ms);
                self.reported_failure = false;
            } else {
                self.report_failure();
            }
        }
    }

    fn report_failure(&mut self) {
        if !self.reported_failure {
            self.reported_failure = true;
            eprintln!("无法保存活动缺口的原因。重新读取时可能缺少原因。");
        }
    }

    fn finish_open(&mut self, db: &Connection) {
        let saved_end = self.saved_end.take();
        let Some(gap) = self
            .open
            .take()
            .filter(|gap| saved_end != Some(gap.range.end_ms))
        else {
            return;
        };
        if !self.persistent {
            if self.pending.len() == MAX_LIVE_GAPS {
                self.pending.pop_front();
            }
            self.pending.push_back(gap);
            return;
        }
        if self.pending.is_empty() && gap.save(db).is_ok() {
            return;
        }
        self.report_failure();
        if self.pending.len() < MAX_CLOSED_RETRIES * 8 {
            self.pending.push_back(gap);
        }
    }

    fn flush_pending(&mut self, db: &Connection) {
        if !self.persistent {
            return;
        }
        while let Some(gap) = self.pending.front() {
            if gap.save(db).is_err() {
                return;
            }
            self.pending.pop_front();
        }
    }

    pub fn forget_before(&mut self, retained_from: i64) {
        self.pending.retain(|gap| gap.range.end_ms > retained_from);
        if self
            .open
            .is_some_and(|gap| gap.range.end_ms <= retained_from)
        {
            self.open = None;
            self.saved_end = None;
        }
    }

    pub fn interrupt(&mut self, db: &Connection) {
        self.finish_open(db);
        self.flush_pending(db);
        self.previous = None;
    }

    pub fn stop(&mut self, db: &Connection, at_ms: i64) {
        self.interrupt(db);
        if self.persistent
            && db
                .execute(
                    "INSERT OR REPLACE INTO activity_stop (id, at_ms) VALUES (1, ?1)",
                    [at_ms],
                )
                .is_err()
        {
            self.report_failure();
        }
    }

    pub fn in_range(&self, db: &Connection, range: ActivityRange) -> rusqlite::Result<Vec<Gap>> {
        let mut query = db.prepare_cached(
            "SELECT start_ms, end_ms, reason FROM activity_gaps
             WHERE end_ms > ?1 AND start_ms < ?2 LIMIT ?3",
        )?;
        let mut gaps = query
            .query_map(
                params![
                    range.start_ms,
                    range.end_ms,
                    MAX_HISTORY_SEGMENTS as i64 + 1
                ],
                |row| {
                    let code = row.get::<_, i64>(2)? as usize;
                    Ok(Gap {
                        range: ActivityRange {
                            start_ms: row.get(0)?,
                            end_ms: row.get(1)?,
                        },
                        reason: *REASONS.get(code).ok_or(rusqlite::Error::InvalidQuery)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if gaps.len() > MAX_HISTORY_SEGMENTS {
            return Err(rusqlite::Error::InvalidQuery);
        }
        gaps.extend(self.pending.iter().copied());
        gaps.extend(self.open);
        gaps.retain_mut(|gap| {
            let Some(clipped) = range.clip(gap.range.start_ms, gap.range.end_ms) else {
                return false;
            };
            gap.range = clipped;
            true
        });
        Ok(gaps)
    }
}
