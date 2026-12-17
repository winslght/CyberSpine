//! Short-lived local history of existing foreground samples and observed locks.

mod app_usage;
pub(crate) mod foreground_review;
mod gaps;
mod history;
pub(in crate::desktop_resident) mod workspace_return;
pub(super) mod wrap_up;

use super::{Clock, clock};
use cyberspine_agent::resident::desktop::WakeReason;
use cyberspine_cognition::wake_gate::{Activity, situation::SituationTelemetry};
use cyberspine_ipc::{
    ControlRevision,
    today::{
        ActivityDistribution, ActivitySegment, AppTotal, MAX_RECENT_SEGMENTS, MAX_TODAY_APPS,
        TodayFocus,
        history::{ActivityRange, GapReason},
        summary::{DailySummary, MAX_SEGMENTS},
    },
};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::{HashMap, VecDeque},
    io::{self, Write},
    path::Path,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use wrap_up::EndReason;

pub(super) const FILE_NAME: &str = "activity.db";
const MIN_APP_MS: i64 = 5_000;
const MAX_SAMPLE_GAP_MS: i64 = 5_000;
const CHECKPOINT_MS: i64 = 5_000;
const MAX_CLOSED_RETRIES: usize = 8;
const OVERFLOW_LOG_INTERVAL: Duration = Duration::from_secs(60);

#[derive(PartialEq, Eq)]
pub(super) enum Reading<'a> {
    App(&'a str),
    Idle,
    Locked,
    Unavailable(GapReason),
}

pub(super) fn unlocked_reading(
    telemetry: SituationTelemetry,
    foreground: Option<&str>,
) -> Option<Reading<'_>> {
    // Idle is a positive observation. A missing idle reading may not veto
    // a successfully observed foreground app.
    if matches!(telemetry, SituationTelemetry::Sample { context, .. }
        if matches!(context.activity, Activity::Idle { .. }))
    {
        return Some(Reading::Idle);
    }
    Some(foreground.map_or(
        Reading::Unavailable(GapReason::ForegroundUnavailable),
        Reading::App,
    ))
}

fn day_start(now: Clock) -> Option<i64> {
    ActivityRange::beijing_day_start(now.unix_ms)
}

fn retention_start(today: i64) -> i64 {
    today.saturating_sub(86_400_000)
}

fn beijing_time(unix_ms: i64) -> String {
    let seconds = (unix_ms.div_euclid(1_000) + 8 * 3_600).rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3_600,
        seconds / 60 % 60,
        seconds % 60
    )
}

pub(super) struct Timeline(Mutex<Recorder>, AtomicBool);

impl Timeline {
    pub(super) fn exists(root: &Path) -> bool {
        root.join(FILE_NAME).is_file()
    }

    #[cfg(test)]
    pub(super) fn open(root: &Path, now: Clock) -> rusqlite::Result<Self> {
        Self::open_with_scope(root, now, false)
    }

    pub(super) fn open_with_scope(
        root: &Path,
        now: Clock,
        app_usage_only: bool,
    ) -> rusqlite::Result<Self> {
        Ok(Self(
            Mutex::new(Recorder::open_with_scope(
                &root.join(FILE_NAME),
                now,
                app_usage_only,
            )?),
            AtomicBool::new(false),
        ))
    }

    fn lock_for_observation(&self, now: Clock) -> Option<MutexGuard<'_, Recorder>> {
        let Self(recorder, reported_poison) = self;
        match recorder.lock() {
            Ok(recorder) => Some(recorder),
            Err(_) => {
                // This recorder is never recovered after poisoning.
                if !reported_poison.swap(true, Ordering::Relaxed) {
                    let time = beijing_time(now.unix_ms);
                    let _ = writeln!(
                        io::stderr().lock(),
                        "活动记录出错。北京时间 {time} 发现后台故障，活动停止记录。此后时间线和今日用时会缺数据，请重启 CyberSpine。"
                    );
                }
                None
            }
        }
    }

    pub(super) fn observe(
        &self,
        now: Clock,
        tick: i64,
        revision: ControlRevision,
        reading: Option<Reading<'_>>,
    ) {
        if let Some(mut recorder) = self.lock_for_observation(now) {
            recorder.observe(now, tick, revision, reading);
        }
    }

    pub(super) fn observe_and_match_unlock(
        &self,
        now: Clock,
        tick: i64,
        revision: ControlRevision,
        reading: Option<Reading<'_>>,
    ) -> Option<RecordedLock> {
        let mut recorder = self.lock_for_observation(now)?;
        // Only the immediately preceding live lock can trigger a suggestion.
        // Use the same continuity rule that builds the activity timeline.
        let sample = SampleTime {
            at: now.unix_ms,
            tick,
            revision,
        };
        let lock = (matches!(reading, Some(Reading::App(_) | Reading::Idle))
            && !recorder.failed
            && recorder
                .active
                .as_ref()
                .is_some_and(|run| run.app.is_none() && sample.follows(run.last)))
        .then(|| recorder.latest_lock(now).ok().flatten())
        .flatten();
        recorder.observe(now, tick, revision, reading);
        lock.filter(|_| !recorder.failed)
    }

    pub(super) fn interrupt(&self, now: Clock) {
        if let Ok(mut recorder) = self.0.lock() {
            recorder.interrupt(now);
        }
    }

    pub(super) fn maintain(&self, now: Clock) {
        if let Ok(mut recorder) = self.0.lock() {
            recorder.retry_closed(now);
            recorder.retain(now);
        }
    }

    pub(super) fn stop(&self, now: Clock) {
        if let Ok(mut recorder) = self.0.lock() {
            recorder.stop(now);
        }
    }

    pub(super) fn review_foreground(
        &self,
        review: &mut foreground_review::Review,
        now: Clock,
        tick: i64,
        revision: ControlRevision,
        wake: Option<WakeReason>,
    ) {
        if let Ok(recorder) = self.0.lock()
            && review
                .observe(&recorder.db, now, tick, revision, wake)
                .is_err()
        {
            eprintln!("无法保存前台变化的判断试记。");
        }
    }

    pub(super) fn enable_foreground_review(&self) -> rusqlite::Result<()> {
        let recorder = self.0.lock().map_err(|_| rusqlite::Error::InvalidQuery)?;
        foreground_review::prepare(&recorder.db)
    }

    pub(super) fn latest_lock(&self, now: Clock) -> rusqlite::Result<Option<RecordedLock>> {
        self.0
            .try_lock()
            .map_err(|_| rusqlite::Error::InvalidQuery)?
            .latest_lock(now)
    }

    pub(super) fn distribution(&self, now: Clock) -> Option<ActivityDistribution> {
        self.0.try_lock().ok()?.distribution(now).ok()
    }

    pub(super) fn daily_activity_summary(&self) -> Option<DailySummary> {
        let (now, segments) = {
            let recorder = self.0.try_lock().ok()?;
            let now = clock()?;
            (now, recorder.summary_segments(now).ok()?)
        };
        Some(DailySummary::from_segments(now.unix_ms, segments))
    }
}

pub(super) struct RecordedLock {
    pub end_ms: i64,
    pub before: Option<ActivitySegment>,
}

struct Recorder {
    app_usage_only: bool,
    db: Connection,
    gaps: gaps::Journal,
    day: i64,
    active: Option<Run>,
    closed: VecDeque<(Run, Option<EndReason>)>,
    last_overflow_log: Option<Instant>,
    before_idle: Option<PreLockIdle>,
    idle_before_lock: Option<PreLockActivity>,
    failed: bool,
}

// Only the association is kept in memory. Idle samples stay out of the
// activity database and contribute no foreground time.
struct PreLockIdle {
    app_end: i64,
    last: SampleTime,
}

struct PreLockActivity {
    app_end: i64,
    lock_start: i64,
}

#[derive(Clone, Copy)]
struct SampleTime {
    at: i64,
    tick: i64,
    revision: ControlRevision,
}

impl SampleTime {
    fn follows(self, previous: Self) -> bool {
        self.revision == previous.revision && self.adjacent(previous)
    }

    fn adjacent(self, previous: Self) -> bool {
        let wall = self.at.saturating_sub(previous.at);
        let elapsed = self.tick.saturating_sub(previous.tick);
        (1..MAX_SAMPLE_GAP_MS).contains(&wall)
            && (1..MAX_SAMPLE_GAP_MS).contains(&elapsed)
            && wall.abs_diff(elapsed) < 500
    }
}

struct Run {
    app: Option<String>,
    start: i64,
    last: SampleTime,
    saved: Option<(i64, i64)>, // row id and confirmed end
}

impl Recorder {
    #[cfg(test)]
    fn open(path: &Path, now: Clock) -> rusqlite::Result<Self> {
        Self::open_with_scope(path, now, false)
    }

    fn open_with_scope(path: &Path, now: Clock, app_usage_only: bool) -> rusqlite::Result<Self> {
        let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(100))?;
        db.execute_batch(
            "PRAGMA synchronous = FULL;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS segments (
                 app TEXT,
                 start_ms INTEGER NOT NULL,
                 end_ms INTEGER NOT NULL CHECK(end_ms > start_ms)
             );
             CREATE INDEX IF NOT EXISTS segments_end ON segments(end_ms);",
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !wrap_up::has_end_reason(&tx)? {
            tx.execute_batch(
                "ALTER TABLE segments ADD COLUMN end_reason TEXT
                 CHECK(end_reason IN ('switch', 'lock'));",
            )?;
        }
        let retained_from = retention_start(day);
        gaps::Journal::prepare(&tx, now.unix_ms, retained_from, !app_usage_only)?;
        tx.execute("DELETE FROM segments WHERE end_ms <= ?1", [retained_from])?;
        tx.commit()?;
        if foreground_review::prune(&db, day).is_err() {
            eprintln!("无法清理前台变化的判断试记。");
        }
        #[cfg(any(windows, test))]
        if super::activity_goal::makeup::prune(&db, day).is_err() {
            eprintln!("无法清理补时日历的保存记录。");
        }
        Ok(Self {
            db,
            gaps: gaps::Journal::default(),
            day,
            active: None,
            closed: VecDeque::new(),
            app_usage_only,
            last_overflow_log: None,
            before_idle: None,
            idle_before_lock: None,
            failed: false,
        })
    }

    fn observe(
        &mut self,
        now: Clock,
        tick: i64,
        revision: ControlRevision,
        reading: Option<Reading<'_>>,
    ) {
        self.retry_closed(now);
        let at = now.unix_ms;
        let sample = SampleTime { at, tick, revision };
        let gap_reason = match reading {
            Some(Reading::App(_)) => None,
            Some(Reading::Idle) => Some(GapReason::Idle),
            Some(Reading::Locked) => Some(GapReason::Locked),
            Some(Reading::Unavailable(reason)) => Some(reason),
            None => Some(GapReason::SamplingInterrupted),
        };
        if !self.app_usage_only {
            self.gaps.observe(&self.db, sample, gap_reason);
        }
        let before_idle = self
            .before_idle
            .take()
            .filter(|idle| sample.follows(idle.last))
            .map(|idle| idle.app_end);
        let app = match reading {
            Some(Reading::Idle) => {
                let app_end = before_idle.or_else(|| {
                    self.active
                        .as_ref()
                        .filter(|run| run.app.is_some() && run.keep() && sample.follows(run.last))
                        .map(|run| run.last.at)
                });
                self.close(None);
                if !self.failed {
                    self.before_idle = app_end.map(|app_end| PreLockIdle {
                        app_end,
                        last: sample,
                    });
                }
                self.retain(now);
                return;
            }
            Some(Reading::App(app)) => Some(Some(app)),
            Some(Reading::Locked) if !self.app_usage_only => Some(None),
            Some(Reading::Locked) => None,
            None | Some(Reading::Unavailable(_)) => None,
        };

        let mut end_reason = None;
        if let (Some(run), Some(app)) = (&mut self.active, app)
            && sample.follows(run.last)
        {
            run.last = sample;
            if app == run.app.as_deref() {
                if self.closed.is_empty()
                    && at - run.saved.map_or(run.start, |(_, end)| end) >= CHECKPOINT_MS
                {
                    let result = run.save(&self.db, None);
                    self.report(result);
                }
                self.retain(now);
                return;
            }
            if run.app.is_some()
                && day_start(now).is_some_and(|day| at - run.start.max(day) >= wrap_up::MIN_MS)
            {
                end_reason = Some(if app.is_some() {
                    EndReason::Switch
                } else {
                    EndReason::Lock
                });
            }
        }

        self.close(end_reason);
        self.retain(now);
        if app == Some(None) {
            self.idle_before_lock = before_idle.map(|app_end| PreLockActivity {
                app_end,
                lock_start: at,
            });
        }
        self.active = app.map(|app| Run {
            app: app.map(str::to_owned),
            start: at,
            last: sample,
            saved: None,
        });
    }

    fn interrupt(&mut self, now: Clock) {
        self.retry_closed(now);
        self.close(None);
        self.before_idle = None;
        self.idle_before_lock = None;
        self.gaps.interrupt(&self.db);
        self.retain(now);
    }

    fn stop(&mut self, now: Clock) {
        self.retry_closed(now);
        self.close(None);
        for (run, _) in std::mem::take(&mut self.closed) {
            self.note_write_loss(&run);
        }
        self.before_idle = None;
        self.idle_before_lock = None;
        if !self.app_usage_only {
            self.gaps.stop(&self.db, now.unix_ms);
        }
        self.retain(now);
    }

    fn close(&mut self, end_reason: Option<EndReason>) {
        let Some(mut run) = self.active.take() else {
            return;
        };
        if !run.keep() {
            if run.app.is_some() && !self.app_usage_only {
                self.gaps
                    .add(&self.db, run.start, run.last.at, GapReason::ShortApp);
            }
            return;
        }
        // Keep finalized spans in observation order. A later checkpoint must
        // not take a row ID ahead of an earlier, still-unwritten span.
        if self.closed.is_empty() {
            let result = run.save(&self.db, end_reason);
            let retry = result.as_ref().is_err_and(write_contended);
            if result.is_err() && !retry {
                self.note_write_loss(&run);
            }
            self.report(result);
            if !retry {
                return;
            }
        }
        if self.closed.len() < MAX_CLOSED_RETRIES {
            self.closed.push_back((run, end_reason));
        } else {
            self.note_write_loss(&run);
            if self
                .last_overflow_log
                .is_none_or(|last| last.elapsed() >= OVERFLOW_LOG_INTERVAL)
            {
                self.last_overflow_log = Some(Instant::now());
                let _ = writeln!(
                    io::stderr().lock(),
                    "活动记录出错。等待补存的记录已满，丢失了一段活动记录。时间线可能缺段，今日用时可能少算。"
                );
            }
        }
    }

    fn note_write_loss(&mut self, run: &Run) {
        let start = run.saved.map_or(run.start, |(_, end)| end);
        if !self.app_usage_only {
            self.gaps
                .add(&self.db, start, run.last.at, GapReason::WriteFailed);
        }
    }

    fn retry_closed(&mut self, now: Clock) {
        if self.closed.is_empty() {
            return;
        }
        let retained_from = retention_start(day_start(now).unwrap_or(self.day).max(self.day));
        while let Some((run, end_reason)) = self.closed.front_mut() {
            if run.last.at <= retained_from {
                self.closed.pop_front();
                continue;
            }
            let result = run.save(&self.db, *end_reason);
            if result.as_ref().is_err_and(write_contended) {
                self.report(result);
                break;
            }
            if let Some((run, _)) = self.closed.pop_front()
                && result.is_err()
            {
                self.note_write_loss(&run);
            }
            self.report(result);
        }
    }

    fn retain(&mut self, now: Clock) {
        if let Some(day) = day_start(now)
            && day > self.day
        {
            let retained_from = retention_start(day);
            let result = (|| {
                let tx = self
                    .db
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                tx.execute("DELETE FROM segments WHERE end_ms <= ?1", [retained_from])?;
                gaps::Journal::prune(&tx, retained_from)?;
                tx.commit()
            })();
            if result.is_ok() {
                self.day = day;
                self.gaps.forget_before(retained_from);
                if foreground_review::prune(&self.db, day).is_err() {
                    eprintln!("无法清理前台变化的判断试记。");
                }
                #[cfg(any(windows, test))]
                if super::activity_goal::makeup::prune(&self.db, day).is_err() {
                    eprintln!("无法清理补时日历的保存记录。");
                }
                if let Some(run) = &mut self.active
                    && run.saved.is_some_and(|(_, end)| end <= retained_from)
                {
                    run.saved = None;
                }
                self.closed.retain_mut(|(run, _)| {
                    if run.saved.is_some_and(|(_, end)| end <= retained_from) {
                        run.saved = None;
                    }
                    run.last.at > retained_from
                });
            }
            self.report(result);
        }
    }

    fn report(&mut self, result: rusqlite::Result<()>) {
        if result.is_err() && !self.failed {
            eprintln!("Cannot save desktop activity");
        }
        self.failed = result.is_err() || !self.closed.is_empty();
    }

    #[cfg(test)]
    fn today(&self, now: Clock) -> rusqlite::Result<cyberspine_ipc::today::TodayActivity> {
        Ok(self.distribution(now)?.activity)
    }

    fn latest_lock(&self, now: Clock) -> rusqlite::Result<Option<RecordedLock>> {
        let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
        let (row, start, end) = match self.active.as_ref().filter(|run| run.app.is_none()) {
            // The live span may extend past its most recent disk checkpoint.
            Some(run) if run.keep() => (run.saved.map(|(id, _)| id), run.start, run.last.at),
            Some(_) => return Ok(None),
            None => {
                let Some((id, start, end)) = self
                    .db
                    .query_row(
                        "SELECT rowid, start_ms, end_ms FROM segments WHERE app IS NULL
                     ORDER BY rowid DESC LIMIT 1",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()?
                else {
                    return Ok(None);
                };
                (Some(id), start, end)
            }
        };
        if end > now.unix_ms || end <= day {
            return Ok(None);
        }
        // Only the immediately preceding row can supply the app, either
        // directly before locking or followed by continuously observed idle.
        let app_end = self
            .idle_before_lock
            .as_ref()
            .filter(|activity| activity.lock_start == start)
            .map_or(start, |activity| activity.app_end);
        let before = self
            .db
            .query_row(
                "SELECT app, start_ms, end_ms FROM segments
             WHERE (?1 IS NULL OR rowid < ?1) ORDER BY rowid DESC LIMIT 1",
                [row],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?
            .and_then(|(app, began, ended)| {
                let began = began.max(day);
                (app.is_some() && ended == app_end && began < ended).then_some(ActivitySegment {
                    app,
                    start_ms: began,
                    duration_ms: ended.abs_diff(began),
                })
            });
        Ok(Some(RecordedLock {
            end_ms: end,
            before,
        }))
    }

    fn visit_today(
        &self,
        now: Clock,
        visit: impl FnMut(ActivitySegment) -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
        self.visit_range(day, now.unix_ms, visit)
    }

    fn retained_from_ms(&self) -> i64 {
        retention_start(self.day)
    }

    fn visit_range(
        &self,
        start_ms: i64,
        end_ms: i64,
        mut visit: impl FnMut(ActivitySegment) -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        // Overlay the confirmed live span on its last disk checkpoint.
        let active = self.active.as_ref().filter(|run| run.keep());
        let saved_id = active.and_then(|run| run.saved.map(|(id, _)| id));
        let mut query = self.db.prepare_cached(
            "SELECT app, start_ms, end_ms FROM segments
             WHERE end_ms > ?1 AND start_ms < ?2 AND rowid IS NOT ?3
             UNION ALL SELECT ?4, ?5, ?6 WHERE ?5 IS NOT NULL AND ?6 > ?1 AND ?5 < ?2
             ORDER BY 2, 3",
        )?;
        let mut rows = query.query(params![
            start_ms,
            end_ms,
            saved_id,
            active.and_then(|run| run.app.as_deref()),
            active.map(|run| run.start),
            active.map(|run| run.last.at),
        ])?;
        let range = ActivityRange { start_ms, end_ms };
        let mut prior_end = start_ms;
        while let Some(row) = rows.next()? {
            // Clock corrections can produce overlapping wall-clock ranges.
            // Keep a millisecond in only one span, in timeline order.
            let start = row.get::<_, i64>(1)?.max(prior_end);
            let end = row.get::<_, i64>(2)?;
            let Some(clipped) = range.clip(start, end) else {
                continue;
            };
            prior_end = clipped.end_ms;
            visit(ActivitySegment {
                app: row.get(0)?,
                start_ms: clipped.start_ms,
                duration_ms: clipped.end_ms.abs_diff(clipped.start_ms),
            })?;
        }
        Ok(())
    }

    fn summary_segments(&self, now: Clock) -> rusqlite::Result<Vec<ActivitySegment>> {
        let mut segments = Vec::new();
        self.visit_today(now, |segment| {
            if segments.len() == MAX_SEGMENTS {
                return Err(rusqlite::Error::InvalidQuery);
            }
            segments.push(segment);
            Ok(())
        })?;
        Ok(segments)
    }

    fn distribution(&self, now: Clock) -> rusqlite::Result<ActivityDistribution> {
        let mut totals = HashMap::<String, u64>::new();
        let mut distribution = ActivityDistribution::default();
        let today = &mut distribution.activity;
        let mut previous_end = None;
        let mut total_ms = 0;
        let mut longest_ms = 0;
        let mut stretch_ms = 0;
        let mut last_app_end = None;
        self.visit_today(now, |segment| {
            let start = segment.start_ms;
            let end = segment.end_ms();
            if let Some(prior) = previous_end.filter(|&prior| prior < start) {
                let duration_ms = start.abs_diff(prior);
                distribution.unassigned_ms += duration_ms;
                if distribution.recent_unassigned.len() == MAX_RECENT_SEGMENTS {
                    distribution.recent_unassigned.remove(0);
                }
                distribution.recent_unassigned.push(ActivitySegment {
                    app: None,
                    start_ms: prior,
                    duration_ms,
                });
            }
            previous_end = Some(end);
            let duration_ms = segment.duration_ms;
            if let Some(app) = &segment.app {
                *totals.entry(app.clone()).or_default() += duration_ms;
                total_ms += duration_ms;
                if last_app_end != Some(start) {
                    stretch_ms = 0;
                }
                stretch_ms += duration_ms;
                longest_ms = longest_ms.max(stretch_ms);
                last_app_end = Some(end);
            } else {
                distribution.locked_ms += duration_ms;
                last_app_end = None;
            }
            if today.recent.len() == MAX_RECENT_SEGMENTS {
                today.recent.remove(0);
            }
            today.recent.push(segment);
            Ok(())
        })?;
        today.recent.reverse();
        distribution.recent_unassigned.reverse();
        today.apps = totals
            .into_iter()
            .map(|(app, duration_ms)| AppTotal { app, duration_ms })
            .collect();
        today.apps.sort_unstable_by(|left, right| {
            right
                .duration_ms
                .cmp(&left.duration_ms)
                .then_with(|| left.app.cmp(&right.app))
        });
        today.more_apps = today.apps.len() > MAX_TODAY_APPS;
        today.apps.truncate(MAX_TODAY_APPS);
        today.focus = (total_ms > 0).then_some(TodayFocus {
            total_ms,
            longest_ms,
        });
        Ok(distribution)
    }
}

fn write_contended(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

impl Run {
    fn keep(&self) -> bool {
        self.last.at > self.start && (self.app.is_none() || self.last.at - self.start >= MIN_APP_MS)
    }

    fn save(&mut self, db: &Connection, end_reason: Option<EndReason>) -> rusqlite::Result<()> {
        if !self.keep() {
            return Ok(());
        }
        let end_reason = end_reason.map(EndReason::code);
        let id = match self.saved {
            Some((_, end)) if end == self.last.at && end_reason.is_none() => return Ok(()),
            Some((id, _)) => {
                db.execute(
                    "UPDATE segments SET end_ms = ?1, end_reason = ?2 WHERE rowid = ?3",
                    params![self.last.at, end_reason, id],
                )?;
                id
            }
            None => {
                db.execute(
                    "INSERT INTO segments (app, start_ms, end_ms, end_reason) VALUES (?1, ?2, ?3, ?4)",
                    params![self.app, self.start, self.last.at, end_reason],
                )?;
                db.last_insert_rowid()
            }
        };
        self.saved = Some((id, self.last.at));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Scratch, capture_resident_log};
    use super::*;

    fn at(ms: i64) -> Clock {
        Clock {
            unix_ms: 144_000_000 + ms,
            offset_minutes_east: 0,
        }
    }

    #[test]
    fn foreground_with_missing_idle_is_recorded_for_eight_hours_and_forty_minutes() {
        let end = 8 * 3_600_000 + 40 * 60_000;
        let mut recorder = Recorder::open(Path::new(":memory:"), at(0)).unwrap();
        let revision = ControlRevision::new_instance().unwrap();
        for ms in (0..=end).step_by(1_000) {
            let reading = unlocked_reading(SituationTelemetry::Unavailable, Some("Editor.exe"));
            recorder.observe(at(ms), ms, revision, reading);
        }
        assert_eq!(
            recorder.today(at(end)).unwrap().focus.unwrap().total_ms,
            end as u64
        );
    }

    #[test]
    fn default_usage_fields_are_only_application_and_span() {
        let mut recorder = Recorder::open_with_scope(Path::new(":memory:"), at(0), true).unwrap();
        let revision = ControlRevision::new_instance().unwrap();
        for tick in (0..=7_000).step_by(1_000) {
            recorder.observe(at(tick), tick, revision, Some(Reading::App("Editor.exe")));
        }
        for (tick, reading) in [
            (8_000, Reading::Idle),
            (9_000, Reading::Locked),
            (10_000, Reading::Locked),
            (11_000, Reading::Unavailable(GapReason::Paused)),
        ] {
            recorder.observe(at(tick), tick, revision, Some(reading));
        }
        recorder.stop(at(11_000));

        let counts = recorder
            .db
            .query_row(
                "SELECT (SELECT COUNT(*) FROM segments),
                    (SELECT COUNT(*) FROM activity_gaps),
                    (SELECT COUNT(*) FROM activity_stop)",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(counts, (1, 0, 0));
        let record = recorder
            .db
            .query_row(
                "SELECT app, start_ms, end_ms, end_reason FROM segments",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            record,
            ("Editor.exe".into(), at(0).unix_ms, at(7_000).unix_ms, None)
        );
    }

    #[test]
    fn either_observation_path_reports_a_poisoned_recorder_once() {
        let revision = ControlRevision::new_instance().unwrap();
        for unlock_path_first in [false, true] {
            let scratch = Scratch::new();
            let timeline = Timeline::open(&scratch.0, at(0)).unwrap();
            let Timeline(recorder, reported_poison) = &timeline;
            timeline.observe(at(0), 0, revision, Some(Reading::App("Editor.exe")));
            assert!(!reported_poison.load(Ordering::Relaxed));
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _guard = recorder.lock().unwrap();
                    panic!("test panic while holding the recorder");
                }))
                .is_err()
            );

            if unlock_path_first {
                assert!(
                    timeline
                        .observe_and_match_unlock(at(1_000), 1_000, revision, Some(Reading::Idle))
                        .is_none()
                );
            } else {
                timeline.observe(at(1_000), 1_000, revision, Some(Reading::Locked));
            }
            assert!(reported_poison.load(Ordering::Relaxed));
            timeline.observe(at(2_000), 2_000, revision, Some(Reading::Locked));
            assert!(
                timeline
                    .observe_and_match_unlock(at(3_000), 3_000, revision, Some(Reading::Idle))
                    .is_none()
            );
            assert!(recorder.is_poisoned());
        }
    }

    #[test]
    fn full_retry_queue_reports_drops_at_most_once_per_minute() {
        const PRIVATE_APP: &str = "task282-private-dropped-app.exe";
        let test = concat!(
            module_path!(),
            "::full_retry_queue_reports_drops_at_most_once_per_minute"
        );
        if let Some((stdout, stderr)) = capture_resident_log(test) {
            for private in [PRIVATE_APP, "00:00:56", "00:01:01", "00:01:10", "00:01:15"] {
                assert!(
                    !stdout.contains(private) && !stderr.contains(private),
                    "补存失败的活动明细进入了日志"
                );
            }
            let reports = stderr
                .lines()
                .filter(|line| line.contains("丢失了一段活动记录"));
            let mut count = 0;
            for report in reports {
                assert_eq!(
                    report,
                    "活动记录出错。等待补存的记录已满，丢失了一段活动记录。时间线可能缺段，今日用时可能少算。"
                );
                count += 1;
            }
            assert_eq!(count, 2);
            return;
        }

        let scratch = Scratch::new();
        let path = scratch.0.join(FILE_NAME);
        let revision = ControlRevision::new_instance().unwrap();
        let mut recorder = Recorder::open(&path, at(0)).unwrap();
        recorder.db.busy_timeout(Duration::ZERO).unwrap();
        let mut other = Connection::open(&path).unwrap();
        let writer = other
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let close_run = |recorder: &mut Recorder, index: usize| {
            let start = index as i64 * 7_000;
            for ms in (start..=start + 5_000).step_by(1_000) {
                recorder.observe(at(ms), ms, revision, Some(Reading::App(PRIVATE_APP)));
            }
            recorder.observe(at(start + 6_000), start + 6_000, revision, None);
        };

        for index in 0..MAX_CLOSED_RETRIES {
            close_run(&mut recorder, index);
        }
        assert_eq!(recorder.closed.len(), MAX_CLOSED_RETRIES);
        assert!(recorder.last_overflow_log.is_none());

        close_run(&mut recorder, MAX_CLOSED_RETRIES);
        let first_log = recorder.last_overflow_log.unwrap();
        close_run(&mut recorder, MAX_CLOSED_RETRIES + 1);
        assert_eq!(recorder.last_overflow_log, Some(first_log));
        let expired = first_log - OVERFLOW_LOG_INTERVAL;
        recorder.last_overflow_log = Some(expired);
        close_run(&mut recorder, MAX_CLOSED_RETRIES + 2);
        assert!(recorder.last_overflow_log.unwrap() > expired);
        assert_eq!(recorder.closed.len(), MAX_CLOSED_RETRIES);

        writer.rollback().unwrap();
        recorder.observe(at(80_000), 80_000, revision, None);
        assert!(recorder.closed.is_empty());
        let mut query = recorder
            .db
            .prepare("SELECT start_ms FROM segments ORDER BY rowid")
            .unwrap();
        let saved = query
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            saved,
            (0..MAX_CLOSED_RETRIES)
                .map(|index| at(index as i64 * 7_000).unix_ms)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn busy_database_does_not_lose_closed_activity_or_its_observed_end() {
        let scratch = Scratch::new();
        let path = scratch.0.join(FILE_NAME);
        let revision = ControlRevision::new_instance().unwrap();
        let mut recorder = Recorder::open(&path, at(0)).unwrap();
        recorder.db.busy_timeout(Duration::ZERO).unwrap();
        let mut other = Connection::open(&path).unwrap();
        for ms in (0..600_000).step_by(1_000) {
            recorder.observe(at(ms), ms, revision, Some(Reading::App("Editor.exe")));
        }
        let writer = other
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        for ms in (600_000..660_000).step_by(1_000) {
            recorder.observe(at(ms), ms, revision, Some(Reading::App("Browser.exe")));
        }
        recorder.observe(at(660_000), 660_000, revision, Some(Reading::Locked));
        writer.rollback().unwrap();

        recorder.observe(at(661_000), 661_000, revision, Some(Reading::Locked));
        recorder.observe(at(662_000), 662_000, revision, None);
        drop(recorder);
        let reopened = Recorder::open(&path, at(662_000)).unwrap();
        let mut query = reopened
            .db
            .prepare("SELECT app, start_ms, end_ms, end_reason FROM segments ORDER BY rowid")
            .unwrap();
        let rows = query
            .query_map([], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                (
                    Some("Editor.exe".into()),
                    at(0).unix_ms,
                    at(600_000).unix_ms,
                    Some("switch".to_owned())
                ),
                (
                    Some("Browser.exe".into()),
                    at(600_000).unix_ms,
                    at(660_000).unix_ms,
                    None
                ),
                (None, at(660_000).unix_ms, at(661_000).unix_ms, None),
            ]
        );
        let lock = reopened.latest_lock(at(662_000)).unwrap().unwrap();
        let before = lock.before.unwrap();
        assert_eq!(before.app.as_deref(), Some("Browser.exe"));
        assert_eq!(before.duration_ms, 60_000);
    }

    #[test]
    fn retry_does_not_write_an_expired_span_back_after_two_dates() {
        let scratch = Scratch::new();
        let path = scratch.0.join(FILE_NAME);
        let revision = ControlRevision::new_instance().unwrap();
        let mut recorder = Recorder::open(&path, at(-60_000)).unwrap();
        recorder.db.busy_timeout(Duration::ZERO).unwrap();
        let mut other = Connection::open(&path).unwrap();
        let reader = other.transaction().unwrap();
        reader
            .query_row("SELECT COUNT(*) FROM segments", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        for ms in (-10_000..=-5_000).step_by(1_000) {
            recorder.observe(
                at(ms),
                ms + 10_000,
                revision,
                Some(Reading::App("Editor.exe")),
            );
        }
        recorder.observe(at(-4_000), 6_000, revision, None);
        assert_eq!(recorder.closed.len(), 1);
        reader.rollback().unwrap();

        let next_day = 86_400_000;
        for ms in (next_day..=next_day + 6_000).step_by(1_000) {
            recorder.observe(
                at(ms),
                ms + 10_000,
                revision,
                Some(Reading::App("Browser.exe")),
            );
        }
        recorder.observe(at(next_day + 7_000), 17_000, revision, None);
        let rows: i64 = recorder
            .db
            .query_row("SELECT COUNT(*) FROM segments", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
        let history = recorder.today(at(next_day + 7_000)).unwrap();
        assert_eq!(history.recent[0].app.as_deref(), Some("Browser.exe"));
        assert_eq!(history.recent[0].duration_ms, 6_000);
    }

    #[test]
    fn observed_idle_preserves_pre_lock_app_without_crediting_idle_time() {
        let scratch = Scratch::new();
        let path = scratch.0.join(FILE_NAME);
        let revision = ControlRevision::new_instance().unwrap();
        let mut recorder = Recorder::open(&path, at(0)).unwrap();
        for ms in (0..=60_000).step_by(1_000) {
            recorder.observe(at(ms), ms, revision, Some(Reading::App("Editor.exe")));
        }
        for ms in (61_000..=300_000).step_by(1_000) {
            let reading = unlocked_reading(
                SituationTelemetry::Sample {
                    context: cyberspine_cognition::wake_gate::CoarseContext {
                        activity: Activity::Idle { long: true },
                        ..Default::default()
                    },
                    valid_until_ms: ms + 2_000,
                },
                None,
            );
            recorder.observe(at(ms), ms, revision, reading);
        }
        for ms in (301_000..=310_000).step_by(1_000) {
            recorder.observe(at(ms), ms, revision, Some(Reading::Locked));
        }
        recorder.observe(
            at(311_000),
            311_000,
            revision,
            Some(Reading::App("Terminal.exe")),
        );
        let now = at(312_000);
        let lock = recorder.latest_lock(now).unwrap().unwrap();
        assert_eq!(lock.end_ms, at(311_000).unix_ms);
        assert_eq!(
            lock.before.unwrap(),
            ActivitySegment {
                app: Some("Editor.exe".into()),
                start_ms: at(0).unix_ms,
                duration_ms: 60_000,
            }
        );
        let distribution = recorder.distribution(now).unwrap();
        assert_eq!(distribution.activity.focus.unwrap().total_ms, 60_000);
        assert_eq!(distribution.unassigned_ms, 241_000);
        assert_eq!(distribution.locked_ms, 10_000);

        drop(recorder);
        let reopened = Recorder::open(&path, now).unwrap();
        assert!(reopened.latest_lock(now).unwrap().unwrap().before.is_none());
    }

    #[test]
    fn pre_lock_idle_cannot_bridge_missing_samples_resumed_input_or_policy_changes() {
        let revision = ControlRevision::new_instance().unwrap();
        for (reading, wall, tick, next_revision) in [
            (None, 62_000, 62_000, revision),
            (Some(Reading::App("Other.exe")), 62_000, 62_000, revision),
            (Some(Reading::Idle), 67_000, 67_000, revision),
            (Some(Reading::Idle), 63_000, 62_000, revision),
            (Some(Reading::Idle), 62_000, 62_000, revision.next()),
        ] {
            let scratch = Scratch::new();
            let mut recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(0)).unwrap();
            for ms in (0..=60_000).step_by(1_000) {
                recorder.observe(at(ms), ms, revision, Some(Reading::App("Editor.exe")));
            }
            recorder.observe(at(61_000), 61_000, revision, Some(Reading::Idle));
            recorder.observe(at(wall), tick, next_revision, reading);
            for delta in [1_000, 2_000] {
                recorder.observe(
                    at(wall + delta),
                    tick + delta,
                    next_revision,
                    Some(Reading::Locked),
                );
            }
            let lock = recorder.latest_lock(at(wall + 2_000)).unwrap().unwrap();
            assert!(lock.before.is_none());
        }
    }

    #[test]
    fn unlock_suggestion_requires_a_continuous_live_lock() {
        let revision = ControlRevision::new_instance().unwrap();
        for (unlocked_at, next_revision, unknown) in [
            (67_000, revision, false),
            (63_000, revision.next(), false),
            (64_000, revision, true),
        ] {
            let scratch = Scratch::new();
            let timeline = Timeline::open(&scratch.0, at(0)).unwrap();
            for ms in (0..=60_000).step_by(1_000) {
                timeline.observe(at(ms), ms, revision, Some(Reading::App("Editor.exe")));
            }
            for ms in [61_000, 62_000] {
                timeline.observe(at(ms), ms, revision, Some(Reading::Locked));
            }
            if unknown {
                timeline.observe(at(63_000), 63_000, revision, None);
            }
            assert!(
                timeline
                    .observe_and_match_unlock(
                        at(unlocked_at),
                        unlocked_at,
                        next_revision,
                        Some(Reading::Idle),
                    )
                    .is_none()
            );
            // History remains available for the manual request.
            assert!(timeline.latest_lock(at(unlocked_at)).unwrap().is_some());
        }
    }

    #[test]
    fn switches_pause_lock_and_restart_preserve_only_covered_time() {
        let scratch = Scratch::new();
        let path = scratch.0.join(FILE_NAME);
        let revision = ControlRevision::new_instance().unwrap();
        let mut recorder = Recorder::open(&path, at(0)).unwrap();
        for second in 0..=33 {
            let sample = match second {
                0..=5 => Some(Reading::App("Editor.exe")),
                6..=12 => Some(Reading::App("Browser.exe")),
                13..=15 => None,
                16..=21 => Some(Reading::App("Editor.exe")),
                22..=25 => Some(Reading::Locked),
                _ => Some(Reading::App("Editor.exe")),
            };
            let ms = second * 1000;
            let revision = if second < 13 {
                revision
            } else {
                revision.next()
            };
            recorder.observe(at(ms), ms, revision, sample);
        }
        // An interrupted process leaves only the last confirmed checkpoint of
        // the open span. It cannot fill the restart gap.
        drop(recorder);
        let reopened = Recorder::open(&path, at(34_000)).unwrap();
        let distribution = reopened.distribution(at(34_000)).unwrap();
        assert_eq!(distribution.locked_ms, 4_000);
        assert_eq!(distribution.unassigned_ms, 4_000);
        assert_eq!(
            distribution.recent_unassigned,
            [ActivitySegment {
                app: None,
                start_ms: at(12_000).unix_ms,
                duration_ms: 4_000,
            }]
        );
        let now = at(34_000);
        let summary =
            DailySummary::from_segments(now.unix_ms, reopened.summary_segments(now).unwrap());
        assert_eq!(summary.away_ms(), distribution.locked_ms);
        let today = distribution.activity;
        assert_eq!(summary.active_ms(), today.focus.as_ref().unwrap().total_ms);
        assert_eq!(
            today.focus,
            Some(TodayFocus {
                total_ms: 23_000,
                longest_ms: 12_000
            })
        );
        assert_eq!(
            today
                .apps
                .iter()
                .map(|app| (app.app.as_str(), app.duration_ms))
                .collect::<Vec<_>>(),
            [("Editor.exe", 17_000), ("Browser.exe", 6_000)]
        );
        assert_eq!(
            today
                .recent
                .iter()
                .map(|span| (span.app.as_deref(), span.start_ms, span.duration_ms))
                .collect::<Vec<_>>(),
            [
                (Some("Editor.exe"), at(26_000).unix_ms, 5_000),
                (None, at(22_000).unix_ms, 4_000),
                (Some("Editor.exe"), at(16_000).unix_ms, 6_000),
                (Some("Browser.exe"), at(6_000).unix_ms, 6_000),
                (Some("Editor.exe"), at(0).unix_ms, 6_000),
            ]
        );
    }

    #[test]
    fn summary_reads_beyond_recent_list_and_uses_confirmed_live_end_once() {
        let scratch = Scratch::new();
        let mut recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(0)).unwrap();
        for minute in 0..13 {
            let start = at(minute * 60_000 - 1_000).unix_ms;
            recorder
                .db
                .execute(
                    "INSERT INTO segments (app, start_ms, end_ms) VALUES ('Editor.exe', ?1, ?2)",
                    params![start, start + 6_000],
                )
                .unwrap();
        }
        let revision = ControlRevision::new_instance().unwrap();
        for second in 0..=7 {
            recorder.observe(
                at(900_000 + second * 1000),
                second * 1000,
                revision,
                Some(Reading::App("Browser.exe")),
            );
        }
        assert_eq!(
            recorder.active.as_ref().unwrap().saved.unwrap().1,
            at(905_000).unix_ms
        );
        let now = at(908_000);
        let segments = recorder.summary_segments(now).unwrap();
        let count = segments.len();
        let summary = DailySummary::from_segments(now.unix_ms, segments);
        assert_eq!(count, 14);
        assert_eq!(summary.active_ms(), 5_000 + 12 * 6_000 + 7_000);
        assert_eq!(
            recorder.today(now).unwrap().recent.len(),
            MAX_RECENT_SEGMENTS
        );
    }

    #[test]
    fn flickers_drop_and_today_clips_at_beijing_midnight() {
        let scratch = Scratch::new();
        let path = scratch.0.join(FILE_NAME);
        let revision = ControlRevision::new_instance().unwrap();
        let mut recorder = Recorder::open(&path, at(-4000)).unwrap();
        for second in -4..=10 {
            let app = match second {
                ..=2 => "Editor.exe",
                3..=4 => "Flicker.exe",
                _ => "Browser.exe",
            };
            recorder.observe(
                at(second * 1000),
                (second + 4) * 1000,
                revision,
                Some(Reading::App(app)),
            );
        }
        let today = recorder.today(at(10_000)).unwrap();
        assert_eq!(
            today.focus,
            Some(TodayFocus {
                total_ms: 8_000,
                longest_ms: 5_000
            })
        );
        assert_eq!(today.recent[1].start_ms, at(0).unix_ms);
        assert_eq!(today.recent[1].duration_ms, 3_000);
        assert_eq!(today.apps.len(), 2);
        assert_eq!(today.apps[0].app, "Browser.exe");
        assert_eq!(today.apps[1].app, "Editor.exe");
    }
}
