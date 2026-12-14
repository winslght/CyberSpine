use super::*;
use crate::episode::{WeeklyEpisodeSummary, weekly_summary};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "cs-journal-daily-counts-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder.create(&dir).unwrap();
        Self(dir)
    }

    fn store(&self) -> DailyCountStore<'_> {
        DailyCountStore::new(&self.0)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn day(offset: u64) -> MinuteBucket {
    // 1970-01-02 in Beijing starts at 1970-01-01 16:00 UTC.
    MinuteBucket::from_unix_ms(
        (16 * 60 + offset * MINUTES_PER_DAY) * super::super::MILLIS_PER_MINUTE,
    )
}

fn observed(quiet: u8, escalated: u8) -> DailyEpisodeSummary {
    DailyEpisodeSummary::Observed(DailyEpisodeCounts {
        sensed: 0,
        quiet,
        escalated,
    })
}

#[test]
fn resident_snapshots_overwrite_and_continue_saved_totals_on_same_day_restart() {
    let temp = Temp::new();
    let store = temp.store();
    let first_day = day(2).unix_minute() * 60_000;
    let later_day = day(4).unix_minute() * 60_000;
    let mut first = resident_daily_count_sink(temp.0.clone());
    first(first_day, first_day + 1, 1, 0).unwrap();
    first(first_day, first_day + 60_001, 4, 1).unwrap();
    drop(first);

    let mut restarted = resident_daily_count_sink(temp.0.clone());
    let temp_path = temp.0.join(TEMP_FILE);
    fs::create_dir(&temp_path).unwrap();
    assert_eq!(
        restarted(first_day, first_day + 61_001, 1, 0),
        Err(WriteFailed)
    );
    fs::remove_dir(&temp_path).unwrap();
    restarted(first_day, first_day + 121_001, 2, 0).unwrap();
    restarted(first_day, first_day + 121_001, 2, 0).unwrap();
    restarted(later_day, later_day + 1, 0, 1).unwrap();

    let days = store.last_seven_days(day(4)).unwrap();
    assert_eq!(
        days[4..],
        [observed(6, 1), DailyEpisodeSummary::NoData, observed(0, 1)]
    );
}

#[test]
fn reopening_preserves_calendar_gaps_and_recorded_zero_for_weekly_summary() {
    let temp = Temp::new();
    let store = temp.store();
    let empty = [DailyEpisodeSummary::NoData; DAYS];
    assert_eq!(store.last_seven_days(day(8)), Ok(empty));
    assert_eq!(weekly_summary(&empty), WeeklyEpisodeSummary::NoData);
    store.record_day(day(2), 1, 4, 7).unwrap();
    store.record_day(day(5), 2, 0, 0).unwrap();
    store.record_day(day(7), 3, 5, 1).unwrap();

    let days = temp.store().last_seven_days(day(8)).unwrap();
    let mut expected = empty;
    expected[0] = observed(4, 7);
    expected[3] = observed(0, 0);
    expected[5] = observed(5, 1);
    assert_eq!(days, expected);
    assert_eq!(
        weekly_summary(&days),
        WeeklyEpisodeSummary::Observed {
            totals: DailyEpisodeCounts {
                sensed: 0,
                quiet: 9,
                escalated: 8,
            },
            days_with_data: 3,
        }
    );
}

#[test]
fn retry_is_idempotent_and_capture_time_controls_replacement_after_reopen() {
    let temp = Temp::new();
    temp.store().record_day(day(6), 10, 6, 5).unwrap();
    let store = temp.store();
    store.record_day(day(6), 10, 6, 5).unwrap();
    assert_eq!(store.record_day(day(6), 9, 9, 9), Err(StaleSnapshot));
    assert_eq!(store.record_day(day(6), 10, 9, 9), Err(ConflictingSnapshot));
    assert_eq!(store.last_seven_days(day(6)).unwrap()[6], observed(6, 5));

    // A later cumulative snapshot may be a correction.
    store.record_day(day(6), 11, 8, 2).unwrap();
    assert_eq!(
        temp.store().last_seven_days(day(6)).unwrap()[6],
        observed(8, 2)
    );
    assert_eq!(store.record_day(day(6), 10, 6, 5), Err(StaleSnapshot));
}

#[test]
fn daily_and_weekly_wake_counts_keep_the_99_plus_cap() {
    let temp = Temp::new();
    let store = temp.store();
    store.record_day(day(2), 1, u8::MAX, 82).unwrap();
    store.record_day(day(2), 1, 99, 82).unwrap();
    store.record_day(day(3), 2, 1, 23).unwrap();

    let days = store.last_seven_days(day(3)).unwrap();
    assert_eq!(days[5], observed(99, 82));
    assert_eq!(
        weekly_summary(&days),
        WeeklyEpisodeSummary::Observed {
            totals: DailyEpisodeCounts {
                sensed: 0,
                quiet: 99,
                escalated: 99,
            },
            days_with_data: 2,
        }
    );
}

#[test]
fn rolling_window_evicts_expired_days_and_accepts_backfill_within_the_window() {
    let temp = Temp::new();
    let store = temp.store();
    store.record_day(day(4), 1, 1, 0).unwrap();
    store.record_day(day(11), 2, 2, 0).unwrap();
    store.record_day(day(5), 3, 3, 0).unwrap();
    assert_eq!(store.record_day(day(4), 4, 4, 0), Err(ExpiredDay));

    let mut expected = [DailyEpisodeSummary::NoData; DAYS];
    expected[0] = observed(3, 0);
    expected[6] = observed(2, 0);
    assert_eq!(store.last_seven_days(day(11)), Ok(expected));
    let mut historical = [DailyEpisodeSummary::NoData; DAYS];
    historical[6] = observed(3, 0);
    assert_eq!(store.last_seven_days(day(5)), Ok(historical));

    store.record_day(day(20), 5, 0, 4).unwrap();
    assert_eq!(
        store.last_seven_days(day(11)),
        Ok([DailyEpisodeSummary::NoData; DAYS])
    );
    assert_eq!(store.last_seven_days(day(20)).unwrap()[6], observed(0, 4));
    assert_eq!(
        fs::metadata(temp.0.join(DATA_FILE)).unwrap().len(),
        (BODY_BYTES + CHECKSUM_BYTES) as u64
    );
}

#[test]
fn day_keys_use_the_callers_minute_buckets_on_the_same_calendar_grid() {
    let temp = Temp::new();
    let store = temp.store();
    store.record_day(day(0), 0, 1, 1).unwrap();
    let off_grid =
        MinuteBucket::from_unix_ms((day(1).unix_minute() - 1) * super::super::MILLIS_PER_MINUTE);
    assert_eq!(store.record_day(off_grid, 1, 2, 3), Err(InvalidDay));
    assert_eq!(store.last_seven_days(off_grid), Err(InvalidDay));
    let mut expected = [DailyEpisodeSummary::NoData; DAYS];
    expected[5] = observed(1, 1);
    assert_eq!(store.last_seven_days(day(1)), Ok(expected));
}

#[test]
fn invalid_size_checksum_and_file_type_are_unreadable() {
    let temp = Temp::new();
    let store = temp.store();
    let path = temp.0.join(DATA_FILE);
    store.record_day(day(6), 1, 0, 0).unwrap();
    let bytes = fs::read(&path).unwrap();
    let mut changed = bytes.clone();
    changed[8 + 10] = 1;
    let mut trailing = bytes.clone();
    trailing.push(0);
    for invalid in [&[][..], &bytes[..bytes.len() - 1], &changed, &trailing] {
        fs::write(&path, invalid).unwrap();
        assert_eq!(store.last_seven_days(day(6)), Err(Unreadable));
        assert_eq!(store.record_day(day(7), 2, 0, 0), Err(Unreadable));
        assert_eq!(fs::read(&path).unwrap(), invalid);
    }

    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(store.last_seven_days(day(6)), Err(Unreadable));
}

#[test]
fn busy_lock_and_failed_save_preserve_the_last_published_window() {
    let temp = Temp::new();
    let store = temp.store();
    store.record_day(day(6), 1, 2, 3).unwrap();
    let lock = store.lock().unwrap();
    let second = temp.store();
    assert_eq!(second.record_day(day(6), 2, 4, 5), Err(Locked));
    assert_eq!(second.last_seven_days(day(6)), Err(Locked));
    drop(lock);

    let temp_path = temp.0.join(TEMP_FILE);
    fs::create_dir(&temp_path).unwrap();
    assert_eq!(second.record_day(day(6), 2, 4, 5), Err(WriteFailed));
    assert_eq!(second.last_seven_days(day(6)).unwrap()[6], observed(2, 3));
    fs::remove_dir(&temp_path).unwrap();
    second.record_day(day(6), 2, 4, 5).unwrap();
    assert_eq!(store.last_seven_days(day(6)).unwrap()[6], observed(4, 5));
}
