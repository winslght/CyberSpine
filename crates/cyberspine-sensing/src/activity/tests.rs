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
