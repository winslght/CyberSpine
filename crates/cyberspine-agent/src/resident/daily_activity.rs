use super::{
    AuditSink, BEIJING_OFFSET_MINUTES, Clock, DropAudit, ResidentController, calendar_day,
};
use cyberspine_resident::daily_activity::{
    DailyActivityCounter, DailyActivityCounts, DailyActivitySnapshot, DayKey, PollOutcome,
};

const WRITE_INTERVAL_MS: i64 = 60_000;

/// Saves a cumulative snapshot of the resident's judged rounds for one day.
/// The trusted host supplies the sink before polling.
pub trait DailyActivitySink: Send {
    /// Returns true once the sink has accepted the snapshot.
    fn record_day(
        &mut self,
        day_start_ms: u64,
        captured_at_ms: u64,
        quiet: u8,
        escalated: u8,
    ) -> bool;
}

impl<F, E> DailyActivitySink for F
where
    F: FnMut(u64, u64, u8, u8) -> Result<(), E> + Send,
{
    fn record_day(
        &mut self,
        day_start_ms: u64,
        captured_at_ms: u64,
        quiet: u8,
        escalated: u8,
    ) -> bool {
        self(day_start_ms, captured_at_ms, quiet, escalated).is_ok()
    }
}

impl<A: AuditSink> ResidentController<A> {
    pub fn with_daily_activity_sink(
        mut self,
        sink: Option<impl DailyActivitySink + 'static>,
    ) -> Self {
        self.daily_activity.persistence = sink.map(|sink| Persistence {
            sink: Box::new(sink),
            dirty: None,
            last_attempt: None,
            failed: false,
        });
        self
    }
}

#[derive(Default)]
pub(super) struct DailyActivity {
    day: Option<DayKey>,
    counter: DailyActivityCounter,
    persistence: Option<Persistence>,
}

struct Persistence {
    sink: Box<dyn DailyActivitySink>,
    dirty: Option<(u64, DailyActivityCounts)>,
    last_attempt: Option<i64>,
    failed: bool,
}

impl DailyActivity {
    pub(super) fn snapshot(&mut self, clock: Clock) -> DailyActivitySnapshot {
        if let Some(day) = self.day
            && calendar_day(clock, BEIJING_OFFSET_MINUTES) == Some(day.0)
        {
            return self.counter.snapshot(day);
        }
        DailyActivitySnapshot::NoData
    }

    pub(super) fn record(
        &mut self,
        clock: Clock,
        monotonic_ms: i64,
        outcome: PollOutcome,
        audit: &mut impl AuditSink,
    ) {
        let Some(day) = calendar_day(clock, BEIJING_OFFSET_MINUTES).map(DayKey) else {
            return;
        };
        let new_day = self.day != Some(day);
        if new_day {
            if let Some(persistence) = &mut self.persistence {
                if let Some(prior) = self.day {
                    persistence.flush(prior, clock, monotonic_ms, true, audit);
                }
                // A rollover gets one final opportunity. Keep the writer bounded
                // to the active day and carry any failure cooldown into it.
                persistence.dirty = None;
            }
            self.day = Some(day);
        }
        let previous = self.counter.snapshot(day);
        self.counter.record(day, outcome);
        let Some(persistence) = &mut self.persistence else {
            return;
        };
        let snapshot = self.counter.snapshot(day);
        if (snapshot != previous || persistence.dirty.is_some())
            && let DailyActivitySnapshot::Observed(counts) = snapshot
            && let Ok(captured_at_ms) = u64::try_from(clock.unix_ms)
        {
            persistence.dirty = Some((captured_at_ms, counts));
        }
        persistence.flush(day, clock, monotonic_ms, new_day, audit);
    }
}

impl Persistence {
    fn flush(
        &mut self,
        day: DayKey,
        clock: Clock,
        monotonic_ms: i64,
        force: bool,
        audit: &mut impl AuditSink,
    ) {
        let due = self
            .last_attempt
            .is_none_or(|last| monotonic_ms.saturating_sub(last) >= WRITE_INTERVAL_MS);
        let Some((captured_at_ms, counts)) = self.dirty.filter(|_| due || (force && !self.failed))
        else {
            return;
        };
        // The journal uses unsigned Unix time. The key comes from an i64
        // millisecond sample, so conversion to u64 leaves room for the offset.
        let Some(day_start_ms) = u64::try_from(day.0)
            .ok()
            .and_then(|day| (day * 86_400_000).checked_sub(BEIJING_OFFSET_MINUTES as u64 * 60_000))
        else {
            return;
        };
        self.last_attempt = Some(monotonic_ms);
        if self
            .sink
            .record_day(day_start_ms, captured_at_ms, counts.quiet, counts.escalated)
        {
            self.dirty = None;
            self.failed = false;
        } else if !self.failed {
            self.failed = true;
            audit.record(DropAudit {
                created_at_ms: clock.unix_ms,
                actor: "agent",
                action: "daily_counts_write_failed",
                subject: "journal",
                detail: serde_json::Value::Null,
            });
        }
    }
}
