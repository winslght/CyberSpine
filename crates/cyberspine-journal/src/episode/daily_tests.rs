use super::*;

#[test]
fn daily_summary_includes_the_start_and_excludes_the_end_per_observation() {
    let mut journal = EpisodeJournal::default();
    let first = journal.start().unwrap();
    let second = journal.start().unwrap();
    let third = journal.start().unwrap();
    for (id, minute, code) in [
        (first, 99, Code::Sensed),
        (first, 100, Code::WakeQuiet),
        (first, 100, Code::WakeQuiet),
        (second, 100, Code::Sensed),
        (second, 160, Code::WakeQuiet),
        (third, 160, Code::Sensed),
        (third, 159, Code::WakeEscalate),
    ] {
        journal.record(id, MinuteBucket(minute), code).unwrap();
    }

    assert_eq!(
        journal.daily_summary(MinuteBucket(100), MinuteBucket(160)),
        DailyEpisodeSummary::Observed(DailyEpisodeCounts {
            sensed: 1,
            quiet: 1,
            escalated: 1,
        }),
    );
    assert_eq!(
        journal.daily_summary(MinuteBucket(99), MinuteBucket(100)),
        DailyEpisodeSummary::Observed(DailyEpisodeCounts {
            sensed: 1,
            quiet: 0,
            escalated: 0,
        }),
    );
}

#[test]
fn daily_summary_saturates_each_counter() {
    for (wake, quiet, escalated) in [(Code::WakeQuiet, 99, 0), (Code::WakeEscalate, 0, 99)] {
        let mut journal = EpisodeJournal::default();
        for _ in 0..=DAILY_EPISODE_COUNT_CAP {
            let id = journal.start().unwrap();
            journal.record(id, MinuteBucket(7), Code::Sensed).unwrap();
            journal.record(id, MinuteBucket(7), wake).unwrap();
        }
        assert_eq!(
            journal.daily_summary(MinuteBucket(7), MinuteBucket(8)),
            DailyEpisodeSummary::Observed(DailyEpisodeCounts {
                sensed: 99,
                quiet,
                escalated,
            }),
        );
    }
}

#[test]
fn daily_summary_requires_in_day_evidence() {
    let mut journal = EpisodeJournal::default();
    let start = MinuteBucket(7);
    let end = MinuteBucket(8);
    assert_eq!(
        journal.daily_summary(start, end),
        DailyEpisodeSummary::NoData
    );

    journal.start().unwrap();
    let outside = journal.start().unwrap();
    journal.record(outside, end, Code::Sensed).unwrap();
    journal
        .record_limb_receipt(outside, end, LimbOutcome::Unknown)
        .unwrap();
    assert_eq!(
        journal.daily_summary(start, end),
        DailyEpisodeSummary::NoData
    );
    assert_eq!(journal.daily_summary(end, end), DailyEpisodeSummary::NoData);
    assert_eq!(
        journal.daily_summary(end, start),
        DailyEpisodeSummary::NoData
    );
}

#[test]
fn daily_summary_distinguishes_other_evidence_from_no_data() {
    let mut journal = EpisodeJournal::default();
    let start = MinuteBucket(7);
    let end = MinuteBucket(8);
    let id = journal.start().unwrap();
    let zero_counts = DailyEpisodeSummary::Observed(DailyEpisodeCounts::default());
    journal
        .record_limb_receipt(id, start, LimbOutcome::Unknown)
        .unwrap();
    assert_eq!(journal.daily_summary(start, end), zero_counts);

    let id = journal.start().unwrap();
    journal.record(id, end, Code::Executed).unwrap();
    journal
        .record_limb_receipt(id, MinuteBucket(9), LimbOutcome::Completed)
        .unwrap();
    assert_eq!(journal.daily_summary(end, MinuteBucket(9)), zero_counts);

    journal
        .record(id, MinuteBucket(10), Code::WakeDeferred)
        .unwrap();
    assert_eq!(
        journal.daily_summary(MinuteBucket(10), MinuteBucket(11)),
        zero_counts
    );
}

#[test]
fn daily_summary_output_contains_only_presence_and_bounded_counts() {
    let mut journal = EpisodeJournal::default();
    let id = journal.start().unwrap();
    let start = MinuteBucket(29_876_543);
    journal.record(id, start, Code::Sensed).unwrap();

    let counts: Option<(u8, u8, u8)> = match journal.daily_summary(start, MinuteBucket(29_876_544))
    {
        DailyEpisodeSummary::NoData => None,
        DailyEpisodeSummary::Observed(DailyEpisodeCounts {
            sensed,
            quiet,
            escalated,
        }) => Some((sensed, quiet, escalated)),
    };
    assert_eq!(counts, Some((1, 0, 0)));
}
