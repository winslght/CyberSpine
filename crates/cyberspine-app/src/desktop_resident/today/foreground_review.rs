//! Evaluate a wait-before-review rule against the resident's saved foreground spans.

use super::{CHECKPOINT_MS, Clock, day_start};
use cyberspine_agent::resident::desktop::WakeReason;
use cyberspine_ipc::ControlRevision;
use rusqlite::{Connection, params};

const STAY_MS: i64 = 15_000;
const SETTLE_MS: i64 = STAY_MS + CHECKPOINT_MS;
const RETAINED: i64 = 256;

pub(super) fn prepare(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS foreground_reviews (
             at_ms INTEGER PRIMARY KEY,
             trigger INTEGER NOT NULL CHECK(trigger IN (1, 2)),
             result INTEGER NOT NULL CHECK(result IN (1, 2, 3, 4))
         );",
    )
}

fn has_table(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema
                       WHERE type = 'table' AND name = 'foreground_reviews')",
        [],
        |row| row.get(0),
    )
}

pub(super) fn prune(db: &Connection, day: i64) -> rusqlite::Result<()> {
    if has_table(db)? {
        db.execute("DELETE FROM foreground_reviews WHERE at_ms < ?1", [day])?;
    }
    Ok(())
}

#[repr(i64)]
#[derive(Clone, Copy)]
enum Trigger {
    Change = 1,
    Deferred = 2,
}

#[repr(i64)]
#[derive(Debug, PartialEq, Eq)]
enum ResultCode {
    Stayed = 1,
    Switched = 2,
    Locked = 3,
    Insufficient = 4,
}

struct Candidate {
    at: i64,
    tick: i64,
    day: i64,
    revision: ControlRevision,
    trigger: Trigger,
}

#[derive(Default)]
pub(in crate::desktop_resident) struct Review(Option<Candidate>);

impl Review {
    pub(in crate::desktop_resident) fn cancel(&mut self) {
        self.0 = None;
    }

    pub(super) fn observe(
        &mut self,
        db: &Connection,
        now: Clock,
        tick: i64,
        revision: ControlRevision,
        wake: Option<WakeReason>,
    ) -> rusqlite::Result<()> {
        let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
        if let Some(candidate) = self.0.take()
            && candidate.revision == revision
            && candidate.day == day
        {
            let elapsed = tick.saturating_sub(candidate.tick);
            let wall = now.unix_ms.saturating_sub(candidate.at);
            if elapsed >= 0 && elapsed.abs_diff(wall) < 500 {
                if elapsed < SETTLE_MS || wall < SETTLE_MS {
                    self.0 = Some(candidate);
                    return Ok(());
                }
                let result = evaluate(db, candidate.at)?;
                let tx = db.unchecked_transaction()?;
                tx.execute(
                    "INSERT INTO foreground_reviews (at_ms, trigger, result) VALUES (?1, ?2, ?3)
                     ON CONFLICT(at_ms) DO NOTHING",
                    params![candidate.at, candidate.trigger as i64, result as i64],
                )?;
                tx.execute(
                    "DELETE FROM foreground_reviews WHERE at_ms IN (
                         SELECT at_ms FROM foreground_reviews ORDER BY at_ms DESC LIMIT -1 OFFSET ?1
                     )",
                    [RETAINED],
                )?;
                tx.commit()?;
            }
        }
        let trigger = match wake {
            Some(WakeReason::ActiveForeground) => Trigger::Change,
            Some(WakeReason::Coalesced) => Trigger::Deferred,
            _ => return Ok(()),
        };
        self.0 = Some(Candidate {
            at: now.unix_ms,
            tick,
            day,
            revision,
            trigger,
        });
        Ok(())
    }
}

fn evaluate(db: &Connection, at: i64) -> rusqlite::Result<ResultCode> {
    let until = at + STAY_MS;
    let mut query = db.prepare_cached(
        "SELECT app, start_ms, end_ms FROM segments
         WHERE end_ms > ?1 AND start_ms < ?2 ORDER BY start_ms, end_ms",
    )?;
    let mut rows = query.query(params![at, until])?;
    let Some(first) = rows.next()? else {
        return Ok(ResultCode::Insufficient);
    };
    let Some(initial) = first.get::<_, Option<String>>(0)? else {
        return Ok(ResultCode::Insufficient);
    };
    let first_start: i64 = first.get(1)?;
    let first_end: i64 = first.get(2)?;
    if first_start > at {
        return Ok(ResultCode::Insufficient);
    }
    let mut result = if first_end >= until {
        ResultCode::Stayed
    } else {
        ResultCode::Insufficient
    };
    let mut prior_end = first_end;
    while let Some(row) = rows.next()? {
        let start: i64 = row.get(1)?;
        let end: i64 = row.get(2)?;
        if start < prior_end || end <= start {
            return Ok(ResultCode::Insufficient);
        }
        prior_end = end;
        if result == ResultCode::Insufficient {
            match row.get::<_, Option<String>>(0)? {
                None => result = ResultCode::Locked,
                Some(app) if !app.eq_ignore_ascii_case(&initial) => result = ResultCode::Switched,
                _ => {}
            }
        }
    }
    Ok(result)
}

#[cfg(any(windows, test))]
mod report;

#[cfg(windows)]
pub(crate) use report::run;

#[cfg(test)]
mod tests {
    use super::{super::*, *};
    use crate::desktop_resident::tests::Scratch;

    fn at(ms: i64) -> Clock {
        Clock {
            unix_ms: 144_000_000 + ms,
            offset_minutes_east: 0,
        }
    }

    #[test]
    fn foreground_review_uses_saved_spans_and_explains_the_result() {
        for (second_reading, expected) in [
            (Some(Reading::App("Editor.exe")), "值得再看"),
            (
                Some(Reading::App("Terminal.exe")),
                "先安静，15 秒内又看到另一个应用",
            ),
            (Some(Reading::Locked), "先安静，15 秒内记录到了锁屏"),
            (None, "无法判断，连续记录不足"),
        ] {
            let scratch = Scratch::new();
            let mut recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(0)).unwrap();
            let revision = ControlRevision::new_instance().unwrap();
            assert!(
                report::read(&scratch.0, at(0))
                    .unwrap()
                    .contains("还没有前台变化的判断试记")
            );
            prepare(&recorder.db).unwrap();
            let mut review = Review::default();
            for ms in (0..=SETTLE_MS).step_by(1_000) {
                let reading = if ms < 8_000 {
                    Some(Reading::App("Editor.exe"))
                } else {
                    match second_reading {
                        Some(Reading::App(app)) => Some(Reading::App(app)),
                        Some(Reading::Locked) => Some(Reading::Locked),
                        _ => None,
                    }
                };
                recorder.observe(at(ms), ms, revision, reading);
                review
                    .observe(
                        &recorder.db,
                        at(ms),
                        ms,
                        revision,
                        matches!(ms, 0 | 10_000).then_some(WakeReason::ActiveForeground),
                    )
                    .unwrap();
                if ms == 15_000 {
                    let report = report::read(&scratch.0, at(ms)).unwrap();
                    assert!(report.contains("还没有已完成"));
                }
            }
            let report = report::read(&scratch.0, at(SETTLE_MS)).unwrap();
            assert!(report.contains("保留的样本共 1 条"), "{report}");
            assert!(report.contains(expected), "{report}");
            assert!(!report.contains(".exe"), "{report}");

            prune(&recorder.db, at(0).unix_ms + 1).unwrap();
            assert!(
                report::read(&scratch.0, at(SETTLE_MS))
                    .unwrap()
                    .contains("还没有已完成")
            );
        }
    }

    #[test]
    fn foreground_review_rejects_overlaps_and_drops_candidates_across_policy_changes() {
        let scratch = Scratch::new();
        let recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(0)).unwrap();
        prepare(&recorder.db).unwrap();
        let start = at(0).unix_ms;
        for (app, from, until) in [
            ("Editor.exe", start, start + STAY_MS),
            ("Terminal.exe", start + 8_000, start + SETTLE_MS),
        ] {
            recorder
                .db
                .execute(
                    "INSERT INTO segments (app, start_ms, end_ms) VALUES (?1, ?2, ?3)",
                    params![app, from, until],
                )
                .unwrap();
        }
        assert_eq!(
            evaluate(&recorder.db, start).unwrap(),
            ResultCode::Insufficient
        );

        let mut review = Review::default();
        review
            .observe(
                &recorder.db,
                at(0),
                0,
                ControlRevision::new_instance().unwrap(),
                Some(WakeReason::Coalesced),
            )
            .unwrap();
        review
            .observe(
                &recorder.db,
                at(SETTLE_MS),
                SETTLE_MS,
                ControlRevision::new_instance().unwrap(),
                None,
            )
            .unwrap();
        assert!(
            report::read(&scratch.0, at(SETTLE_MS))
                .unwrap()
                .contains("还没有已完成")
        );
    }
}
