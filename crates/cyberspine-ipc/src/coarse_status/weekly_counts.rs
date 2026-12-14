use super::{DailyCount, read_cached_projection};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

const DAYS: usize = 7;

/// Supplies a cached, nonblocking projection for the authenticated Ui status read.
/// Return NoData only if all seven days were checked and had no records.
/// Return None if the seven-day projection is unavailable.
pub trait WeeklyCountsProvider: Send + Sync {
    fn weekly_counts(&self) -> Option<WeeklyCountsBucket>;
}

pub(crate) fn read_weekly_counts(
    provider: &dyn WeeklyCountsProvider,
    timeout: Duration,
    now: &impl Fn() -> Instant,
) -> WeeklyCountsBucket {
    read_cached_projection(|| provider.weekly_counts(), timeout, now)
}

/// One day of coarse activity counts. A recorded day can have all-zero counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum WeeklyDayCounts {
    NoData {},
    Counts {
        rounds: DailyCount,
        quiet: DailyCount,
        escalated: DailyCount,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum WeeklyCountsBucket {
    Unknown {},
    NoData {},
    Counts(RecordedWeek),
}

impl Default for WeeklyCountsBucket {
    fn default() -> Self {
        Self::Unknown {}
    }
}

impl WeeklyCountsBucket {
    pub(super) fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown {})
    }

    /// Build from seven checked days, oldest first and today last.
    pub fn from_days(days: [WeeklyDayCounts; DAYS]) -> Self {
        let mut recorded_days = 0;
        let mut total_rounds = 0u8;
        let mut total_quiet = 0u8;
        let mut total_escalated = 0u8;
        for day in days {
            let WeeklyDayCounts::Counts {
                rounds,
                quiet,
                escalated,
            } = day
            else {
                continue;
            };
            recorded_days += 1;
            total_rounds = total_rounds.saturating_add(rounds.count());
            total_quiet = total_quiet.saturating_add(quiet.count());
            total_escalated = total_escalated.saturating_add(escalated.count());
        }
        if recorded_days == 0 {
            return Self::NoData {};
        }
        Self::Counts(RecordedWeek {
            recorded_days,
            days,
            rounds: DailyCount::from_capped_count(total_rounds.min(DailyCount::CAP)).unwrap(),
            quiet: DailyCount::from_capped_count(total_quiet.min(DailyCount::CAP)).unwrap(),
            escalated: DailyCount::from_capped_count(total_escalated.min(DailyCount::CAP)).unwrap(),
        })
    }
}

/// A week with at least one recorded day, including capped weekly totals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RecordedWeekWire")]
pub struct RecordedWeek {
    recorded_days: u8,
    days: [WeeklyDayCounts; DAYS],
    rounds: DailyCount,
    quiet: DailyCount,
    escalated: DailyCount,
}

impl RecordedWeek {
    pub fn recorded_days(&self) -> u8 {
        self.recorded_days
    }

    /// Seven checked days, oldest first and today last.
    pub fn days(&self) -> &[WeeklyDayCounts; DAYS] {
        &self.days
    }

    pub fn rounds(&self) -> DailyCount {
        self.rounds
    }

    pub fn quiet(&self) -> DailyCount {
        self.quiet
    }

    pub fn escalated(&self) -> DailyCount {
        self.escalated
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordedWeekWire {
    recorded_days: u8,
    days: [WeeklyDayCounts; DAYS],
    rounds: DailyCount,
    quiet: DailyCount,
    escalated: DailyCount,
}

impl TryFrom<RecordedWeekWire> for RecordedWeek {
    type Error = &'static str;

    fn try_from(wire: RecordedWeekWire) -> Result<Self, Self::Error> {
        match WeeklyCountsBucket::from_days(wire.days) {
            WeeklyCountsBucket::Counts(week)
                if (week.recorded_days, week.rounds, week.quiet, week.escalated)
                    == (wire.recorded_days, wire.rounds, wire.quiet, wire.escalated) =>
            {
                Ok(week)
            }
            _ => Err("weekly counts disagree with recorded days"),
        }
    }
}
