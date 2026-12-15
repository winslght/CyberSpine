//! Short-lived local history of existing foreground samples and observed locks.

use super::{Clock, clock, weekly_counts::beijing_day_start};
use cyberspine_ipc::{
    ControlRevision,
    today::{
        ActivityDistribution, ActivitySegment, AppTotal, MAX_RECENT_SEGMENTS, MAX_TODAY_APPS,
        TodayFocus,
        summary::{DailySummary, MAX_SEGMENTS},
    },
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::{collections::HashMap, path::Path, sync::Mutex, time::Duration};

const FILE_NAME: &str = "activity.db";
const MIN_APP_MS: i64 = 5_000;
const MAX_SAMPLE_GAP_MS: i64 = 5_000;
const CHECKPOINT_MS: i64 = 5_000;

#[derive(PartialEq, Eq)]
pub(super) enum Reading<'a> {
    App(&'a str),
    Locked,
}

fn day_start(now: Clock) -> Option<i64> {
    i64::try_from(beijing_day_start(now)?.unix_minute() * 60_000).ok()
}

pub(super) struct Timeline(Mutex<Recorder>);

impl Timeline {
    pub(super) fn exists(root: &Path) -> bool {
        root.join(FILE_NAME).is_file()
    }

    pub(super) fn open(root: &Path, now: Clock) -> rusqlite::Result<Self> {
        Ok(Self(Mutex::new(Recorder::open(
            &root.join(FILE_NAME),
            now,
        )?)))
    }

    pub(super) fn observe(
        &self,
        now: Clock,
        tick: i64,
        revision: ControlRevision,
        reading: Option<Reading<'_>>,
    ) {
        if let Ok(mut recorder) = self.0.lock() {
            recorder.observe(now, tick, revision, reading);
        }
    }

    pub(super) fn interrupt(&self, now: Clock) {
        if let Ok(mut recorder) = self.0.lock() {
            recorder.close();
            recorder.retain(now);
        }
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
    db: Connection,
    day: i64,
    active: Option<Run>,
    failed: bool,
}

struct Run {
    app: Option<String>,
    start: i64,
    end: i64,
    tick: i64,
    revision: ControlRevision,
    saved: Option<(i64, i64)>, // row id and confirmed end
}

impl Recorder {
    fn open(path: &Path, now: Clock) -> rusqlite::Result<Self> {
        let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
        let db = Connection::open_with_flags(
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
        db.execute("DELETE FROM segments WHERE end_ms <= ?1", [day])?;
        Ok(Self {
            db,
            day,
            active: None,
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
        let end = now.unix_ms;
        if let (Some(run), Some(reading)) = (&mut self.active, &reading)
            && run.revision == revision
            && (1..MAX_SAMPLE_GAP_MS).contains(&end.saturating_sub(run.end))
            && (1..MAX_SAMPLE_GAP_MS).contains(&tick.saturating_sub(run.tick))
        {
            // A wall-clock jump creates a break rather than phantom focus.
            if (end - run.end).abs_diff(tick - run.tick) < 500 {
                run.end = end;
                run.tick = tick;
                let app = match reading {
                    Reading::App(app) => Some(*app),
                    Reading::Locked => None,
                };
                if app == run.app.as_deref() {
                    if end - run.saved.map_or(run.start, |(_, end)| end) >= CHECKPOINT_MS {
                        let result = run.save(&self.db);
                        self.report(result);
                    }
                    self.retain(now);
                    return;
                }
            }
        }

        self.close();
        self.retain(now);
        self.active = reading.map(|reading| Run {
            app: match reading {
                Reading::App(app) => Some(app.to_owned()),
                Reading::Locked => None,
            },
            start: end,
            end,
            tick,
            revision,
            saved: None,
        });
    }

    fn close(&mut self) {
        if let Some(mut run) = self.active.take() {
            let result = run.save(&self.db);
            self.report(result);
        }
    }

    fn retain(&mut self, now: Clock) {
        if let Some(day) = day_start(now)
            && day > self.day
        {
            let result = self
                .db
                .execute("DELETE FROM segments WHERE end_ms <= ?1", [day]);
            if result.is_ok() {
                self.day = day;
                if let Some(run) = &mut self.active
                    && run.saved.is_some_and(|(_, end)| end <= day)
                {
                    run.saved = None;
                }
            }
            self.report(result.map(|_| ()));
        }
    }

    fn report(&mut self, result: rusqlite::Result<()>) {
        if result.is_err() && !self.failed {
            eprintln!("Cannot save desktop activity");
        }
        self.failed = result.is_err();
    }

    #[cfg(test)]
    fn today(&self, now: Clock) -> rusqlite::Result<cyberspine_ipc::today::TodayActivity> {
        Ok(self.distribution(now)?.activity)
    }

    fn latest_lock(&self, now: Clock) -> rusqlite::Result<Option<RecordedLock>> {
        let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
        let (row, start, end) = match self.active.as_ref().filter(|run| run.app.is_none()) {
            // The live span may extend past its most recent disk checkpoint.
            Some(run) if run.keep() => (run.saved.map(|(id, _)| id), run.start, run.end),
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
        // Read the immediately preceding row in recording order. Wall-clock
        // overlaps are normalized for display but cannot establish adjacency.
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
                (app.is_some() && ended == start && began < ended).then_some(ActivitySegment {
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
        mut visit: impl FnMut(ActivitySegment) -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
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
            day,
            now.unix_ms,
            saved_id,
            active.and_then(|run| run.app.as_deref()),
            active.map(|run| run.start),
            active.map(|run| run.end),
        ])?;
        let mut prior_end = day;
        while let Some(row) = rows.next()? {
            let app: Option<String> = row.get(0)?;
            let start = row.get::<_, i64>(1)?.max(day);
            let end = row.get::<_, i64>(2)?.min(now.unix_ms);
            // Clock corrections can produce overlapping wall-clock ranges.
            // Keep a millisecond in only one span, in timeline order.
            let start = start.max(prior_end);
            if end <= start {
                continue;
            }
            prior_end = end;
            visit(ActivitySegment {
                app,
                start_ms: start,
                duration_ms: end.abs_diff(start),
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

impl Run {
    fn keep(&self) -> bool {
        self.end > self.start && (self.app.is_none() || self.end - self.start >= MIN_APP_MS)
    }

    fn save(&mut self, db: &Connection) -> rusqlite::Result<()> {
        if !self.keep() {
            return Ok(());
        }
        let id = match self.saved {
            Some((_, end)) if end == self.end => return Ok(()),
            Some((id, _)) => {
                db.execute(
                    "UPDATE segments SET end_ms = ?1 WHERE rowid = ?2",
                    params![self.end, id],
                )?;
                id
            }
            None => {
                db.execute(
                    "INSERT INTO segments (app, start_ms, end_ms) VALUES (?1, ?2, ?3)",
                    params![self.app, self.start, self.end],
                )?;
                db.last_insert_rowid()
            }
        };
        self.saved = Some((id, self.end));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Scratch;
    use super::*;

    fn at(ms: i64) -> Clock {
        Clock {
            unix_ms: 144_000_000 + ms,
            offset_minutes_east: 0,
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
                    "INSERT INTO segments VALUES ('Editor.exe', ?1, ?2)",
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
