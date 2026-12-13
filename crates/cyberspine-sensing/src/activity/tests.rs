use super::*;
use ActivityState::{Active, Idle, Locked, Unknown};
use DurationBucket::{FiveToThirtyMinutes, OneToFiveMinutes, ThirtyMinutesOrMore, UnderMinute};
use serde_json::json;

fn test_transition(
    at_ms: TimestampMs,
    covered_until_ms: TimestampMs,
    state: ActivityState,
) -> ActivityTransition {
    ActivityTransition {
        at_ms,
        covered_until_ms,
        state,
    }
}

fn episode(state: ActivityState, duration_bucket: DurationBucket) -> ActivityEpisode {
    ActivityEpisode {
        state,
        duration_bucket,
    }
}

#[test]
fn uncovered_time_and_explicit_unknown_stay_unknown() {
    let summary = summarize_activity(
        [
            test_transition(60_000, 170_000, Active),
            test_transition(120_000, 150_000, Unknown),
            test_transition(180_000, 240_000, Active),
        ],
        0,
        540_000,
        5,
    )
    .unwrap();
    assert_eq!(
        summary.episodes,
        [
            episode(Unknown, OneToFiveMinutes),
            episode(Active, OneToFiveMinutes),
            episode(Unknown, OneToFiveMinutes),
            episode(Active, OneToFiveMinutes),
            episode(Unknown, FiveToThirtyMinutes),
        ]
    );
    assert_eq!(summary.transition_count, 4);
    assert_eq!(summary.dropped_episodes, 0);
}

#[test]
fn adjacent_equal_states_merge_before_bucketing_and_changes_split() {
    let summary = summarize_activity(
        [
            test_transition(0, 30_000, Active),
            test_transition(30_000, 300_000, Active),
            test_transition(60_000, 119_999, Idle),
            test_transition(119_999, 1_919_999, Locked),
        ],
        0,
        1_919_999,
        4,
    )
    .unwrap();
    assert_eq!(
        summary.episodes,
        [
            episode(Active, OneToFiveMinutes),
            episode(Idle, UnderMinute),
            episode(Locked, ThirtyMinutesOrMore),
        ]
    );
    assert_eq!(summary.transition_count, 2);
}

#[test]
fn retention_counts_all_episodes_even_when_cap_is_zero() {
    let transitions = (0..100)
        .map(|time| test_transition(time, time + 1, if time % 2 == 0 { Active } else { Locked }));
    let summary = summarize_activity(transitions.clone(), 0, 100, 3).unwrap();
    assert_eq!(
        summary.episodes,
        [
            episode(Locked, UnderMinute),
            episode(Active, UnderMinute),
            episode(Locked, UnderMinute)
        ]
    );
    assert_eq!(summary.transition_count, 99);
    assert_eq!(summary.dropped_episodes, 97);

    let counts_only = summarize_activity(transitions, 0, 100, 0).unwrap();
    assert!(counts_only.episodes.is_empty());
    assert_eq!(counts_only.transition_count, 99);
    assert_eq!(counts_only.dropped_episodes, 100);
}

#[test]
fn ties_and_window_end_create_no_zero_duration_episodes() {
    let summary = summarize_activity(
        [
            test_transition(0, 30_000, Active),
            test_transition(30_000, 60_000, Locked),
            test_transition(30_000, 60_000, Active),
            test_transition(60_000, 120_000, Idle),
        ],
        0,
        60_000,
        1,
    )
    .unwrap();
    assert_eq!(summary.episodes, [episode(Active, OneToFiveMinutes)]);
    assert_eq!(summary.transition_count, 0);
    assert_eq!(summary.dropped_episodes, 0);
}

#[test]
fn empty_input_is_unknown_and_full_timestamp_range_is_supported() {
    let summary = summarize_activity([], i64::MIN, i64::MAX, 1).unwrap();
    assert_eq!(summary.episodes, [episode(Unknown, ThirtyMinutesOrMore)]);
    assert_eq!(summary.transition_count, 0);
    assert_eq!(
        summarize_activity(
            [test_transition(0, i64::MAX, Unknown)],
            i64::MIN,
            i64::MAX,
            1
        )
        .unwrap(),
        summary,
    );
    assert_eq!(
        summarize_activity([], 0, 0, 1).unwrap(),
        ActivitySummary::default()
    );
}

#[test]
fn invalid_time_ranges_are_rejected() {
    use ActivitySummaryError::*;

    assert_eq!(summarize_activity([], 2, 1, 1), Err(ReversedWindow));
    assert_eq!(
        summarize_activity([test_transition(4, 5, Active)], 0, 3, 1),
        Err(TransitionOutsideWindow)
    );
    assert_eq!(
        summarize_activity([test_transition(1, 0, Active)], 0, 3, 1),
        Err(ReversedCoverage)
    );
    assert_eq!(
        summarize_activity(
            [test_transition(2, 3, Active), test_transition(1, 2, Idle)],
            0,
            3,
            1
        ),
        Err(TransitionOutOfOrder)
    );
}

#[test]
fn serialized_summary_contains_only_coarse_episodes_and_counts() {
    let summary = summarize_activity([test_transition(0, 1, Locked)], 0, 1, 1).unwrap();
    assert_eq!(
        serde_json::to_value(summary).unwrap(),
        json!({
            "episodes": [{"state": "locked", "duration_bucket": "under_minute"}],
            "transition_count": 0,
            "dropped_episodes": 0,
        })
    );
}

#[test]
fn steady_work_starts_silently_and_reports_one_bucketed_session() {
    let mut tracker = WorkSessionTracker::default();
    for second in 0..420 {
        let state = if second < 120 { Active } else { Idle };
        let at = second * 1_000;
        let event = tracker.observe(test_transition(at, at + 1_000, state));
        assert_eq!(event, (second == 1).then_some(WorkSessionEvent::Started));
    }

    let ended = tracker.observe(test_transition(420_000, 421_000, Idle));
    assert_eq!(
        serde_json::to_value(ended).unwrap(),
        json!({
            "event": "ended",
            "duration_bucket": "one_to_five_minutes",
            "interruption_count": 0,
        })
    );
    assert_eq!(
        tracker.observe(test_transition(421_000, 422_000, Idle)),
        None
    );
}

#[test]
fn idle_and_lock_share_a_short_interruption_and_a_long_break_ends_the_session() {
    let mut tracker = WorkSessionTracker::default();
    let mut observe = |seconds: i64, covered_until: i64, state| {
        tracker.observe(test_transition(
            seconds * 1_000,
            covered_until * 1_000,
            state,
        ))
    };
    assert_eq!(observe(0, 30, Active), None);
    assert_eq!(observe(30, 50, Idle), Some(WorkSessionEvent::Started));
    assert_eq!(observe(50, 70, Locked), None);
    assert_eq!(observe(70, 90, Active), None);
    assert_eq!(observe(90, 390, Locked), None);
    assert_eq!(
        observe(390, 400, Active),
        Some(WorkSessionEvent::Ended {
            duration_bucket: Some(OneToFiveMinutes),
            interruption_count: 1,
        })
    );
    assert_eq!(observe(400, 410, Active), Some(WorkSessionEvent::Started));
}

#[test]
fn lost_coverage_and_clock_regression_close_with_unknown_duration() {
    for loss in [
        test_transition(60_001, 61_000, Active),
        test_transition(60_000, 61_000, Unknown),
        test_transition(i64::MIN, i64::MIN + 1, Active),
    ] {
        let mut tracker = WorkSessionTracker::default();
        assert_eq!(tracker.observe(test_transition(0, 0, Active)), None);
        assert_eq!(tracker.observe(test_transition(0, 30_000, Active)), None);
        assert_eq!(
            tracker.observe(test_transition(30_000, 60_000, Active)),
            Some(WorkSessionEvent::Started)
        );
        assert_eq!(
            tracker.observe(loss),
            Some(WorkSessionEvent::Ended {
                duration_bucket: None,
                interruption_count: 0,
            })
        );
        assert_eq!(tracker.observe(loss), None);
    }
}

#[test]
fn daily_focus_distinguishes_no_data_from_a_day_with_zero_credit() {
    let mut tracker = WorkSessionTracker::default();
    tracker.observe(test_transition(0, 120_000, Active));
    let start = tracker
        .observe(test_transition(120_000, 180_000, Active))
        .unwrap();
    let incomplete = tracker
        .observe(test_transition(180_001, 240_000, Active))
        .unwrap();

    assert_eq!(summarize_daily_focus([]), DailyFocusSummary::NoData);
    assert_eq!(summarize_daily_focus([start]), DailyFocusSummary::NoData);
    assert_eq!(
        summarize_daily_focus([start, incomplete]),
        DailyFocusSummary::Summarized {
            total_focus: None,
            longest_stretch: None,
            interruptions: InterruptionBucket::None,
            has_unknown_gaps: true,
        }
    );
}

#[test]
fn daily_focus_buckets_grow_with_confirmed_focus_and_interruptions() {
    let ended = |duration_bucket, interruption_count| WorkSessionEvent::Ended {
        duration_bucket: Some(duration_bucket),
        interruption_count,
    };
    let day = [
        ended(UnderMinute, 0),
        ended(OneToFiveMinutes, 0),
        ended(FiveToThirtyMinutes, 0),
        ended(ThirtyMinutesOrMore, 1),
        ended(ThirtyMinutesOrMore, 3),
        ended(ThirtyMinutesOrMore, 0),
    ];
    let expected = [
        (UnderMinute, UnderMinute, InterruptionBucket::None),
        (OneToFiveMinutes, OneToFiveMinutes, InterruptionBucket::None),
        (
            FiveToThirtyMinutes,
            FiveToThirtyMinutes,
            InterruptionBucket::None,
        ),
        (
            ThirtyMinutesOrMore,
            FiveToThirtyMinutes,
            InterruptionBucket::Few,
        ),
        (
            ThirtyMinutesOrMore,
            FiveToThirtyMinutes,
            InterruptionBucket::Many,
        ),
        (
            ThirtyMinutesOrMore,
            ThirtyMinutesOrMore,
            InterruptionBucket::Many,
        ),
    ];
    for (index, (total, longest, interruptions)) in expected.into_iter().enumerate() {
        assert_eq!(
            summarize_daily_focus(day[..=index].iter().copied()),
            DailyFocusSummary::Summarized {
                total_focus: Some(total),
                longest_stretch: Some(longest),
                interruptions,
                has_unknown_gaps: false,
            }
        );
    }
}

#[test]
fn daily_focus_serializes_only_buckets_and_gaps_never_extend_stretches() {
    let known = WorkSessionEvent::Ended {
        duration_bucket: Some(FiveToThirtyMinutes),
        interruption_count: 0,
    };
    let incomplete = WorkSessionEvent::Ended {
        duration_bucket: None,
        interruption_count: 1,
    };
    let summary = summarize_daily_focus([known, known, known, incomplete, known, known, known]);
    assert_eq!(
        serde_json::to_value(summary).unwrap(),
        json!({
            "status": "summarized",
            "total_focus": "thirty_minutes_or_more",
            "longest_stretch": "five_to_thirty_minutes",
            "interruptions": "few",
            "has_unknown_gaps": true,
        })
    );
}
