//! Process-local counts of completed perception rounds for the caller's day.

/// A caller-chosen day identifier. Only equality matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DayKey(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollOutcome {
    Quiet,
    Escalated,
}

/// A count at this cap represents 99 or more, as in the journal daily summary.
pub const DAILY_ACTIVITY_COUNT_CAP: u8 = 99;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DailyActivityCounts {
    pub rounds: u8,
    pub quiet: u8,
    pub escalated: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DailyActivitySnapshot {
    NoData,
    Observed(DailyActivityCounts),
}

/// Holds only the active day key and two bounded outcome counts.
#[derive(Default)]
pub struct DailyActivityCounter {
    day: Option<DayKey>,
    quiet: u8,
    escalated: u8,
}

impl DailyActivityCounter {
    /// Records one outcome for a completed round. A different key starts a fresh day.
    pub fn record(&mut self, day: DayKey, outcome: PollOutcome) {
        self.enter_day(day);
        let count = match outcome {
            PollOutcome::Quiet => &mut self.quiet,
            PollOutcome::Escalated => &mut self.escalated,
        };
        *count = count.saturating_add(1).min(DAILY_ACTIVITY_COUNT_CAP);
    }

    /// A different key discards the previous day's counts before answering.
    pub fn snapshot(&mut self, day: DayKey) -> DailyActivitySnapshot {
        self.enter_day(day);
        let rounds = self
            .quiet
            .saturating_add(self.escalated)
            .min(DAILY_ACTIVITY_COUNT_CAP);
        if rounds == 0 {
            DailyActivitySnapshot::NoData
        } else {
            DailyActivitySnapshot::Observed(DailyActivityCounts {
                rounds,
                quiet: self.quiet,
                escalated: self.escalated,
            })
        }
    }

    fn enter_day(&mut self, day: DayKey) {
        if self.day != Some(day) {
            *self = Self {
                day: Some(day),
                ..Self::default()
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: DayKey = DayKey(1);
    const TOMORROW: DayKey = DayKey(2);

    #[test]
    fn recorded_zero_outcomes_are_distinct_from_no_data() {
        let mut counter = DailyActivityCounter::default();
        assert_eq!(counter.snapshot(TODAY), DailyActivitySnapshot::NoData);

        counter.record(TODAY, PollOutcome::Quiet);
        assert_eq!(
            counter.snapshot(TODAY),
            DailyActivitySnapshot::Observed(DailyActivityCounts {
                rounds: 1,
                quiet: 1,
                escalated: 0,
            })
        );

        counter.record(TOMORROW, PollOutcome::Escalated);
        assert_eq!(
            counter.snapshot(TOMORROW),
            DailyActivitySnapshot::Observed(DailyActivityCounts {
                rounds: 1,
                quiet: 0,
                escalated: 1,
            })
        );
    }

    #[test]
    fn same_day_snapshots_preserve_accumulation() {
        let mut counter = DailyActivityCounter::default();
        counter.record(TODAY, PollOutcome::Quiet);
        counter.record(TODAY, PollOutcome::Escalated);
        assert_eq!(
            counter.snapshot(TODAY),
            DailyActivitySnapshot::Observed(DailyActivityCounts {
                rounds: 2,
                quiet: 1,
                escalated: 1,
            })
        );
        counter.record(TODAY, PollOutcome::Quiet);
        assert_eq!(
            counter.snapshot(TODAY),
            DailyActivitySnapshot::Observed(DailyActivityCounts {
                rounds: 3,
                quiet: 2,
                escalated: 1,
            })
        );
    }

    #[test]
    fn rounds_and_outcomes_cap_independently_at_99() {
        let mut counter = DailyActivityCounter::default();
        for _ in 0..50 {
            counter.record(TODAY, PollOutcome::Quiet);
            counter.record(TODAY, PollOutcome::Escalated);
        }
        assert_eq!(
            counter.snapshot(TODAY),
            DailyActivitySnapshot::Observed(DailyActivityCounts {
                rounds: 99,
                quiet: 50,
                escalated: 50,
            })
        );

        for _ in 0..300 {
            counter.record(TODAY, PollOutcome::Quiet);
            counter.record(TODAY, PollOutcome::Escalated);
        }
        assert_eq!(
            counter.snapshot(TODAY),
            DailyActivitySnapshot::Observed(DailyActivityCounts {
                rounds: 99,
                quiet: 99,
                escalated: 99,
            })
        );
    }

    #[test]
    fn new_day_snapshot_discards_previous_counts() {
        let mut counter = DailyActivityCounter::default();
        counter.record(TODAY, PollOutcome::Quiet);

        assert_eq!(counter.snapshot(TOMORROW), DailyActivitySnapshot::NoData);
        assert_eq!(counter.snapshot(TODAY), DailyActivitySnapshot::NoData);
        assert_eq!(counter.snapshot(TOMORROW), DailyActivitySnapshot::NoData);

        counter.record(TOMORROW, PollOutcome::Escalated);
        assert_eq!(
            counter.snapshot(TOMORROW),
            DailyActivitySnapshot::Observed(DailyActivityCounts {
                rounds: 1,
                quiet: 0,
                escalated: 1,
            })
        );
    }
}
