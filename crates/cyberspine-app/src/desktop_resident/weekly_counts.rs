use super::clock;
use cyberspine_agent::resident::Clock;
use cyberspine_ipc::{DailyCount, WeeklyCountsBucket, WeeklyCountsProvider, WeeklyDayCounts};
use cyberspine_journal::episode::{
    DAILY_EPISODE_COUNT_CAP, DailyCountStore, DailyEpisodeSummary, MinuteBucket,
};
use std::{path::Path, sync::Mutex};

#[derive(Default)]
pub(super) struct WeeklyCountsCache {
    projection: Mutex<Option<(MinuteBucket, WeeklyCountsBucket)>>,
}

impl WeeklyCountsCache {
    pub(super) fn refresh(&self, root: &Path, now: Clock) {
        let projection = beijing_day_start(now)
            .and_then(|day| read_week(&DailyCountStore::new(root), day).map(|week| (day, week)));
        // Keep journal I/O outside the lock shared with IPC.
        if let Ok(mut cached) = self.projection.lock() {
            *cached = projection;
        }
    }

    pub(super) fn read_at(&self, now: Clock) -> Option<WeeklyCountsBucket> {
        let (day, week) = (*self.projection.try_lock().ok()?)?;
        (day == beijing_day_start(now)?).then_some(week)
    }
}

impl WeeklyCountsProvider for WeeklyCountsCache {
    fn weekly_counts(&self) -> Option<WeeklyCountsBucket> {
        self.read_at(clock()?)
    }
}

pub(super) fn beijing_day_start(now: Clock) -> Option<MinuteBucket> {
    const DAY_MS: u64 = 86_400_000;
    const BEIJING_OFFSET_MS: u64 = 8 * 60 * 60 * 1_000;
    let utc_ms = u64::try_from(now.unix_ms).ok()?;
    let local_day = (utc_ms + BEIJING_OFFSET_MS) / DAY_MS;
    let start_ms = (local_day * DAY_MS).checked_sub(BEIJING_OFFSET_MS)?;
    Some(MinuteBucket::from_unix_ms(start_ms))
}

fn read_week(store: &DailyCountStore<'_>, today: MinuteBucket) -> Option<WeeklyCountsBucket> {
    let mut days = [WeeklyDayCounts::NoData {}; 7];
    for (day, summary) in days.iter_mut().zip(store.last_seven_days(today).ok()?) {
        if let DailyEpisodeSummary::Observed(counts) = summary {
            // A recorded judged round has one of these two outcomes. The store's
            // sensed field is unmeasured, so use the recorded outcomes for rounds.
            let rounds = counts
                .quiet
                .saturating_add(counts.escalated)
                .min(DAILY_EPISODE_COUNT_CAP);
            *day = WeeklyDayCounts::Counts {
                rounds: DailyCount::from_capped_count(rounds)?,
                quiet: DailyCount::from_capped_count(counts.quiet)?,
                escalated: DailyCount::from_capped_count(counts.escalated)?,
            };
        }
    }
    Some(WeeklyCountsBucket::from_days(days))
}
