use super::*;

#[test]
fn weekly_summary_reports_no_data_for_seven_unrecorded_days() {
    assert_eq!(
        weekly_summary(&[DailyEpisodeSummary::NoData; 7]),
        WeeklyEpisodeSummary::NoData,
    );
}

#[test]
fn weekly_summary_counts_only_days_with_evidence() {
    let mut days = [DailyEpisodeSummary::NoData; 7];
    days[0] = DailyEpisodeSummary::Observed(DailyEpisodeCounts {
        sensed: 3,
        quiet: 1,
        escalated: 2,
    });
    days[4] = DailyEpisodeSummary::Observed(DailyEpisodeCounts::default());
    days[6] = DailyEpisodeSummary::Observed(DailyEpisodeCounts {
        sensed: 5,
        quiet: 4,
        escalated: 1,
    });

    assert_eq!(
        weekly_summary(&days),
        WeeklyEpisodeSummary::Observed {
            totals: DailyEpisodeCounts {
                sensed: 8,
                quiet: 5,
                escalated: 3,
            },
            days_with_data: 3,
        },
    );
}

#[test]
fn weekly_summary_preserves_recorded_zero_counts() {
    let zero = DailyEpisodeCounts::default();
    let days = [
        DailyEpisodeSummary::NoData,
        DailyEpisodeSummary::Observed(zero),
    ];
    assert_eq!(
        weekly_summary(&days),
        WeeklyEpisodeSummary::Observed {
            totals: zero,
            days_with_data: 1,
        },
    );
}

#[test]
fn weekly_summary_caps_each_counter() {
    let days = [DailyEpisodeSummary::Observed(DailyEpisodeCounts {
        sensed: 40,
        quiet: 98,
        escalated: 99,
    }); 7];
    assert_eq!(
        weekly_summary(&days),
        WeeklyEpisodeSummary::Observed {
            totals: DailyEpisodeCounts {
                sensed: 99,
                quiet: 99,
                escalated: 99,
            },
            days_with_data: 7,
        },
    );
}

#[test]
fn weekly_summary_accepts_fewer_than_seven_days() {
    assert_eq!(weekly_summary(&[]), WeeklyEpisodeSummary::NoData);

    let counts = DailyEpisodeCounts {
        sensed: 99,
        quiet: 98,
        escalated: 1,
    };
    assert_eq!(
        weekly_summary(&[DailyEpisodeSummary::Observed(counts)]),
        WeeklyEpisodeSummary::Observed {
            totals: counts,
            days_with_data: 1,
        },
    );
}

#[test]
fn weekly_summary_excludes_days_older_than_the_last_seven() {
    let mut days = [DailyEpisodeSummary::NoData; 8];
    days[0] = DailyEpisodeSummary::Observed(DailyEpisodeCounts {
        sensed: 7,
        quiet: 6,
        escalated: 1,
    });
    assert_eq!(weekly_summary(&days), WeeklyEpisodeSummary::NoData);
}
