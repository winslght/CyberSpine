use super::*;
use crate::desktop_resident::tests::Scratch;
use crate::desktop_resident::today::{FILE_NAME, Reading};
use cyberspine_ipc::ControlRevision;
use rusqlite::params;

fn at(ms: i64) -> Clock {
    Clock {
        unix_ms: 144_000_000 + ms,
        offset_minutes_east: 0,
    }
}

fn insert(recorder: &Recorder, app: Option<&str>, start: i64, end: i64) {
    recorder
        .db
        .execute(
            "INSERT INTO segments(app, start_ms, end_ms) VALUES (?1, ?2, ?3)",
            params![app, at(start).unix_ms, at(end).unix_ms],
        )
        .unwrap();
}

const SUMMARY: HistoryQuery = HistoryQuery::Summary { day_start_ms: None };

#[test]
fn empty_history_and_outside_retention_have_no_invented_counts() {
    let scratch = Scratch::new();
    let recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(0)).unwrap();
    let day = day_start(at(0)).unwrap();
    assert!(matches!(
        recorder.history(at(1000), &SUMMARY),
        Some(HistoryReply::Summary {
            bounds, recorded_segments: 0, active_ms: 0, locked_ms: 0,
            unassigned_ms: 1_000, gaps, ..
        }) if bounds.day_start_ms == day && gaps.collection_error_ms == 0
    ));
    assert_eq!(
        page(&recorder, 1_000, &range(0, 1_000, HistoryScope::Unknown)),
        [HistorySegment::gap(
            range_bounds(0, 1_000),
            GapReason::MissingEvidence
        )]
    );
    let prior = HistoryQuery::Summary {
        day_start_ms: Some(day - 2 * DAY_MS),
    };
    assert_eq!(
        recorder.history(at(1000), &prior),
        Some(HistoryReply::OutsideRetention {
            bounds: HistoryBounds {
                day_start_ms: day - 2 * DAY_MS,
                retained_from_day_start_ms: day - DAY_MS
            },
        })
    );
}

#[test]
fn history_pages_and_totals_follow_the_same_recorded_spans() {
    let scratch = Scratch::new();
    let mut recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(0)).unwrap();
    insert(&recorder, Some("Editor.exe"), -1000, 6000);
    insert(&recorder, Some("Browser.exe"), 6000, 12000);
    insert(&recorder, None, 15000, 18000);
    let revision = ControlRevision::new_instance().unwrap();
    for ms in (20_000..=27_000).step_by(1000) {
        recorder.observe(at(ms), ms, revision, Some(Reading::App("Editor.exe")));
    }

    let now = at(27_500);
    let distribution = recorder.distribution(now).unwrap();
    let HistoryReply::Summary {
        bounds,
        snapshot,
        recorded_segments,
        active_ms,
        locked_ms,
        unassigned_ms,
        longest_active_ms,
        ..
    } = recorder.history(now, &SUMMARY).unwrap()
    else {
        panic!("expected summary");
    };
    let focus = distribution.activity.focus.unwrap();
    assert_eq!(recorded_segments, 4);
    assert_eq!(active_ms, focus.total_ms);
    assert_eq!(locked_ms, distribution.locked_ms);
    assert_eq!(unassigned_ms, distribution.unassigned_ms);
    assert_eq!(longest_active_ms, Some(focus.longest_ms));
    assert_eq!(snapshot.as_of_ms, at(27_000).unix_ms);

    let page = |recorder: &Recorder, scope, app: Option<&str>, offset, now| {
        let query = HistoryQuery::Page {
            day_start_ms: bounds.day_start_ms,
            app: app.map(str::to_owned),
            scope,
            offset,
            limit: 1,
            snapshot: Some(HistorySnapshot {
                as_of_ms: snapshot.as_of_ms,
                revision: snapshot.revision.clone(),
            }),
        };
        recorder.history(now, &query).unwrap()
    };
    let first = page(
        &recorder,
        HistoryScope::Recorded,
        Some("Editor.exe"),
        0,
        now,
    );
    let HistoryReply::Page {
        segments,
        total,
        has_more,
        ..
    } = first
    else {
        panic!("expected first page");
    };
    assert_eq!(
        (
            total,
            has_more,
            segments[0].start_ms,
            segments[0].duration_ms
        ),
        (2, true, at(0).unix_ms, 6_000)
    );
    recorder.observe(
        at(28_000),
        28_000,
        revision,
        Some(Reading::App("Editor.exe")),
    );
    let now = at(28_500);
    let last = page(
        &recorder,
        HistoryScope::Recorded,
        Some("Editor.exe"),
        1,
        now,
    );
    let HistoryReply::Page {
        segments,
        total,
        has_more,
        ..
    } = last
    else {
        panic!("an extended live span should still page at its previous confirmed end");
    };
    assert_eq!(
        (
            total,
            has_more,
            segments[0].start_ms,
            segments[0].duration_ms
        ),
        (2, false, at(20_000).unix_ms, 7_000)
    );
    assert!(
        matches!(page(&recorder, HistoryScope::Unassigned, None, 0, now),
        HistoryReply::Page { total: 2, segments, .. } if segments[0].duration_ms == 3000)
    );
    assert!(
        matches!(page(&recorder, HistoryScope::Recorded, Some("NoMatch.exe"), 0, now),
        HistoryReply::Page { total: 0, segments, .. } if segments.is_empty())
    );
    insert(&recorder, Some("Backfilled.exe"), 12_000, 15_000);
    assert_eq!(
        page(&recorder, HistoryScope::Recorded, None, 1, now),
        HistoryReply::Changed { bounds }
    );
    drop(recorder);

    let recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(2 * DAY_MS)).unwrap();
    assert_eq!(
        page(&recorder, HistoryScope::Recorded, None, 1, at(2 * DAY_MS)),
        HistoryReply::OutsideRetention {
            bounds: HistoryBounds {
                retained_from_day_start_ms: bounds.day_start_ms + DAY_MS,
                ..bounds
            }
        }
    );
}

#[test]
fn paging_past_two_full_windows_returns_each_record_once() {
    let scratch = Scratch::new();
    let mut recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(0)).unwrap();
    let seed = recorder.db.transaction().unwrap();
    {
        let mut statement = seed
            .prepare("INSERT INTO segments(app, start_ms, end_ms) VALUES ('Editor.exe', ?1, ?2)")
            .unwrap();
        for index in 0..401 {
            let start = at(index * 6000).unix_ms;
            statement.execute(params![start, start + 5000]).unwrap();
        }
    }
    seed.commit().unwrap();

    let now = at(401 * 6000);
    let HistoryReply::Summary {
        recorded_segments,
        active_ms,
        bounds,
        snapshot,
        ..
    } = recorder.history(now, &SUMMARY).unwrap()
    else {
        panic!("expected a summary of all recorded spans");
    };
    let mut offset = 0;
    let mut duration = 0;
    loop {
        let query = HistoryQuery::Page {
            day_start_ms: bounds.day_start_ms,
            app: Some("Editor.exe".into()),
            scope: HistoryScope::Recorded,
            offset,
            limit: 200,
            snapshot: Some(HistorySnapshot {
                as_of_ms: snapshot.as_of_ms,
                revision: snapshot.revision.clone(),
            }),
        };
        let HistoryReply::Page {
            segments,
            total,
            has_more,
            ..
        } = recorder.history(now, &query).unwrap()
        else {
            panic!("expected a page of recorded spans");
        };
        assert_eq!(total, recorded_segments);
        assert_eq!(segments.len(), (401 - offset).min(200));
        for segment in segments {
            assert_eq!(segment.start_ms, at(offset as i64 * 6000).unix_ms);
            duration += segment.duration_ms;
            offset += 1;
        }
        if !has_more {
            break;
        }
    }
    assert_eq!((offset, duration), (401, active_ms));
}

#[test]
fn locate_returns_the_normal_page_and_keeps_gap_reasons_and_snapshot() {
    let mut recorder = Recorder::open(std::path::Path::new(":memory:"), at(0)).unwrap();
    for index in 1..=32 {
        insert(
            &recorder,
            Some("Editor.exe"),
            index * 1_000,
            (index + 1) * 1_000,
        );
    }
    insert(&recorder, None, 33_000, 34_000);
    let revision = ControlRevision::new_instance().unwrap();
    for (ms, reason) in [
        (34_000, GapReason::Paused),
        (35_000, GapReason::ForegroundUnavailable),
        (36_000, GapReason::ForegroundUnavailable),
    ] {
        recorder.observe(at(ms), ms, revision, Some(Reading::Unavailable(reason)));
    }
    let now = at(36_000);
    let Some(HistoryReply::Summary {
        bounds, snapshot, ..
    }) = recorder.history(now, &SUMMARY)
    else {
        panic!("expected a summary");
    };
    let locate = |recorder: &Recorder, ms| {
        recorder.history(
            now,
            &HistoryQuery::Locate {
                at_ms: at(ms).unix_ms,
                limit: 25,
                snapshot: HistorySnapshot {
                    as_of_ms: snapshot.as_of_ms,
                    revision: snapshot.revision.clone(),
                },
            },
        )
    };
    for (ms, expected_offset, expected_reason, expected_app) in [
        (1_000, 0, None, Some("Editor.exe")),
        (26_000, 25, None, Some("Editor.exe")),
        (33_000, 25, Some(GapReason::Locked), None),
        (34_000, 25, Some(GapReason::Paused), None),
        (35_000, 25, Some(GapReason::ForegroundUnavailable), None),
    ] {
        let located = locate(&recorder, ms);
        let Some(HistoryReply::Page {
            offset,
            segments,
            has_more,
            ..
        }) = &located
        else {
            panic!("expected the page containing {ms}, got {located:?}");
        };
        assert_eq!(
            (*offset, *has_more),
            (expected_offset, expected_offset == 0)
        );
        let hit = segments
            .iter()
            .find(|segment| (segment.start_ms..segment.end_ms()).contains(&at(ms).unix_ms))
            .unwrap();
        assert_eq!((hit.start_ms, hit.duration_ms), (at(ms).unix_ms, 1_000));
        assert_eq!(
            (hit.gap_reason, hit.app.as_deref()),
            (expected_reason, expected_app)
        );
        let page = recorder.history(
            now,
            &HistoryQuery::Page {
                day_start_ms: bounds.day_start_ms,
                app: None,
                scope: HistoryScope::Timeline,
                offset: expected_offset,
                limit: 25,
                snapshot: Some(HistorySnapshot {
                    as_of_ms: snapshot.as_of_ms,
                    revision: snapshot.revision.clone(),
                }),
            },
        );
        assert_eq!(located, page);
    }
    assert!(
        matches!(locate(&recorder, 0), Some(HistoryReply::Page { segments, .. })
        if segments[0].gap_reason == Some(GapReason::MissingEvidence)
            && segments[0].duration_ms == 1_000)
    );
    insert(&recorder, Some("Earlier.exe"), 0, 1_000);
    assert_eq!(
        locate(&recorder, 35_000),
        Some(HistoryReply::Changed { bounds })
    );
}

fn range(start: i64, end: i64, scope: HistoryScope) -> HistoryQuery {
    HistoryQuery::Range {
        range: range_bounds(start, end),
        app: None,
        scope,
        offset: 0,
        limit: 100,
        snapshot: None,
    }
}

fn range_bounds(start: i64, end: i64) -> ActivityRange {
    ActivityRange {
        start_ms: at(start).unix_ms,
        end_ms: at(end).unix_ms,
    }
}

fn page(recorder: &Recorder, now: i64, query: &HistoryQuery) -> Vec<HistorySegment> {
    match recorder.history(at(now), query).unwrap() {
        HistoryReply::Page {
            segments,
            has_more: false,
            ..
        } => segments,
        reply => panic!("expected a single page, got {reply:?}"),
    }
}

#[test]
fn classifies_filtered_failed_and_inactive_intervals_after_reopening() {
    let scratch = Scratch::new();
    let path = scratch.0.join(FILE_NAME);
    let mut recorder = Recorder::open(&path, at(0)).unwrap();
    let revision = ControlRevision::new_instance().unwrap();
    for index in 0..=23 {
        let reading = match index {
            0..=6 => Reading::App("Editor.exe"),
            7..=8 => Reading::App("Short.exe"),
            9..=12 => Reading::Unavailable(GapReason::ForegroundUnavailable),
            13..=14 => Reading::Idle,
            15..=16 => Reading::Locked,
            17..=19 => Reading::Unavailable(GapReason::Paused),
            _ => Reading::Unavailable(GapReason::ForegroundDisabled),
        };
        recorder.observe(at(index * 1_000), index * 1_000, revision, Some(reading));
    }
    recorder.stop(at(23_000));
    drop(recorder);
    let recorder = Recorder::open(&path, at(43_000)).unwrap();
    let segments = page(&recorder, 43_000, &range(0, 43_000, HistoryScope::Timeline));
    assert_eq!(
        segments
            .iter()
            .map(|span| (
                span.start_ms - at(0).unix_ms,
                span.duration_ms,
                span.gap_reason,
            ))
            .collect::<Vec<_>>(),
        [
            (0, 7_000, None),
            (7_000, 1_000, Some(GapReason::ShortApp)),
            (8_000, 1_000, Some(GapReason::MissingEvidence)),
            (9_000, 4_000, Some(GapReason::ForegroundUnavailable)),
            (13_000, 2_000, Some(GapReason::Idle)),
            (15_000, 2_000, Some(GapReason::Locked)),
            (17_000, 3_000, Some(GapReason::Paused)),
            (20_000, 3_000, Some(GapReason::ForegroundDisabled)),
            (23_000, 20_000, Some(GapReason::ResidentStopped)),
        ],
    );
    let HistoryReply::Summary {
        bounds,
        snapshot,
        gaps,
        locked_ms,
        unassigned_ms,
        ..
    } = recorder.history(at(43_000), &SUMMARY).unwrap()
    else {
        panic!("expected classification totals");
    };
    assert_eq!((locked_ms, unassigned_ms), (2_000, 34_000));
    for (scope, expected_duration) in [
        (HistoryScope::Unassigned, unassigned_ms),
        (HistoryScope::Locked, locked_ms),
        (HistoryScope::NotRunning, gaps.not_running_ms),
        (HistoryScope::Discarded, gaps.discarded_ms),
        (HistoryScope::CollectionError, gaps.collection_error_ms),
        (HistoryScope::Unknown, 1_000),
    ] {
        let mut duration = 0;
        let mut previous_end = bounds.day_start_ms;
        for offset in 0.. {
            let HistoryReply::Page {
                segments, has_more, ..
            } = recorder
                .history(
                    at(45_000),
                    &HistoryQuery::Page {
                        day_start_ms: bounds.day_start_ms,
                        app: None,
                        scope,
                        offset,
                        limit: 1,
                        snapshot: Some(HistorySnapshot {
                            as_of_ms: snapshot.as_of_ms,
                            revision: snapshot.revision.clone(),
                        }),
                    },
                )
                .unwrap()
            else {
                panic!("expected the same snapshot for {scope:?}");
            };
            assert_eq!(segments.len(), 1);
            let segment = &segments[0];
            assert!(segment.start_ms >= previous_end);
            if scope == HistoryScope::Unassigned {
                assert!(
                    segment
                        .gap_reason
                        .is_some_and(|reason| reason != GapReason::Locked)
                );
            }
            previous_end = segment.end_ms();
            duration += segment.duration_ms;
            if !has_more {
                break;
            }
        }
        assert_eq!(duration, expected_duration, "{scope:?}");
    }
}

#[test]
fn distinguishes_unreadable_session_failed_poll_and_interrupted_sampling() {
    let mut recorder = Recorder::open(std::path::Path::new(":memory:"), at(0)).unwrap();
    let revision = ControlRevision::new_instance().unwrap();
    for (ms, reason) in [
        (0, GapReason::SessionUnavailable),
        (1_000, GapReason::PollFailed),
        (2_000, GapReason::PollFailed),
        (12_000, GapReason::ForegroundUnavailable),
    ] {
        recorder.observe(at(ms), ms, revision, Some(Reading::Unavailable(reason)));
    }
    let expected = vec![
        HistorySegment::gap(range_bounds(0, 1_000), GapReason::SessionUnavailable),
        HistorySegment::gap(range_bounds(1_000, 2_000), GapReason::PollFailed),
        HistorySegment::gap(range_bounds(2_000, 12_000), GapReason::SamplingInterrupted),
    ];
    assert_eq!(
        page(
            &recorder,
            12_000,
            &range(0, 12_000, HistoryScope::CollectionError)
        ),
        &expected[..2]
    );
    assert_eq!(
        page(&recorder, 12_000, &range(0, 12_000, HistoryScope::Unknown)),
        &expected[2..]
    );
    assert_eq!(
        page(
            &recorder,
            12_000,
            &range(0, 12_000, HistoryScope::Unassigned)
        ),
        expected
    );
}

#[test]
fn contiguous_app_and_lock_leave_only_unknown_time_at_day_edges() {
    let recorder = Recorder::open(std::path::Path::new(":memory:"), at(0)).unwrap();
    insert(&recorder, Some("Editor.exe"), 60_000, 120_000);
    insert(&recorder, None, 120_000, 180_000);
    assert!(matches!(
        recorder.history(at(240_000), &SUMMARY),
        Some(HistoryReply::Summary {
            unassigned_ms: 120_000,
            active_ms: 60_000,
            locked_ms: 60_000,
            ..
        })
    ));
    assert_eq!(
        page(
            &recorder,
            240_000,
            &range(0, 240_000, HistoryScope::Unknown)
        ),
        [
            HistorySegment::gap(range_bounds(0, 60_000), GapReason::MissingEvidence),
            HistorySegment::gap(range_bounds(180_000, 240_000), GapReason::MissingEvidence),
        ]
    );
}

#[test]
fn failed_write_is_queryable_after_the_database_recovers() {
    let scratch = Scratch::new();
    let path = scratch.0.join(FILE_NAME);
    let mut recorder = Recorder::open(&path, at(0)).unwrap();
    recorder
        .db
        .execute_batch(
            "CREATE TRIGGER fail_activity BEFORE INSERT ON segments
         BEGIN SELECT RAISE(FAIL, 'simulated write failure'); END;",
        )
        .unwrap();
    let revision = ControlRevision::new_instance().unwrap();
    for ms in (0..7_000).step_by(1_000) {
        recorder.observe(at(ms), ms, revision, Some(Reading::App("Editor.exe")));
    }
    recorder.observe(at(7_000), 7_000, revision, Some(Reading::Idle));
    recorder.stop(at(8_000));
    drop(recorder);
    let recorder = Recorder::open(&path, at(10_000)).unwrap();
    let segments = page(
        &recorder,
        10_000,
        &range(0, 10_000, HistoryScope::Discarded),
    );
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].gap_reason, Some(GapReason::WriteFailed));
    assert_eq!(segments[0].duration_ms, 6_000);
}

#[test]
fn half_open_range_clips_cross_midnight_and_recovers_yesterday_after_restart() {
    let scratch = Scratch::new();
    let path = scratch.0.join(FILE_NAME);
    let recorder = Recorder::open(&path, at(-10_000)).unwrap();
    insert(&recorder, Some("EndsAtStart.exe"), -9_000, -4_000);
    insert(&recorder, Some("BeforeMidnight.exe"), -4_000, -2_000);
    insert(&recorder, Some("CrossesMidnight.exe"), -2_000, 2_000);
    insert(&recorder, Some("EndsAfterEnd.exe"), 2_000, 5_000);
    insert(&recorder, Some("StartsAtEnd.exe"), 5_000, 10_000);
    drop(recorder);
    let recorder = Recorder::open(&path, at(12_000)).unwrap();

    let selected = page(
        &recorder,
        12_000,
        &range(-4_000, 5_000, HistoryScope::Active),
    );
    assert_eq!(
        selected
            .iter()
            .map(|span| (span.app.as_deref(), span.duration_ms))
            .collect::<Vec<_>>(),
        [
            (Some("BeforeMidnight.exe"), 2_000),
            (Some("CrossesMidnight.exe"), 4_000),
            (Some("EndsAfterEnd.exe"), 3_000),
        ]
    );
    let clipped = page(
        &recorder,
        12_000,
        &range(-1_000, 1_000, HistoryScope::Timeline),
    );
    assert_eq!(clipped.len(), 1);
    assert_eq!(
        (clipped[0].start_ms, clipped[0].end_ms()),
        (at(-1_000).unix_ms, at(1_000).unix_ms)
    );
    let clipped = page(
        &recorder,
        7_000,
        &range(5_000, 20_000, HistoryScope::Timeline),
    );
    assert_eq!(clipped[0].end_ms(), at(7_000).unix_ms);
    let partial = page(
        &recorder,
        12_000,
        &range(-2 * DAY_MS, -2_000, HistoryScope::Active),
    );
    assert_eq!(partial.len(), 2);
    assert_eq!(partial[0].start_ms, at(-9_000).unix_ms);
    assert!(matches!(
        recorder.history(
            at(12_000),
            &range(-2 * DAY_MS, -DAY_MS, HistoryScope::Timeline)
        ),
        Some(HistoryReply::OutsideRetention { .. }),
    ));
    assert!(matches!(
        recorder.history(at(12_000), &range(20_000, 30_000, HistoryScope::Timeline)),
        Some(HistoryReply::NoRecords { .. }),
    ));
}

#[test]
fn clipping_a_legacy_hole_keeps_missing_evidence_distinct_from_a_confirmed_stop() {
    let recorder = Recorder::open(std::path::Path::new(":memory:"), at(0)).unwrap();
    insert(&recorder, Some("Before.exe"), 0, 10_000);
    let after = 8 * 3_600_000 + 40 * 60_000 + 10_000;
    insert(&recorder, Some("After.exe"), after, after + 10_000);
    let spans = page(
        &recorder,
        after + 10_000,
        &range(12_000, after - 1, HistoryScope::Unknown),
    );
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].gap_reason, Some(GapReason::MissingEvidence));
    assert_eq!(
        (spans[0].start_ms, spans[0].end_ms()),
        (at(12_000).unix_ms, at(after - 1).unix_ms)
    );
}

#[test]
fn normal_usage_explains_live_gaps_without_persisting_extra_records() {
    let scratch = Scratch::new();
    let path = scratch.0.join(FILE_NAME);
    let mut recorder = Recorder::open_with_scope(&path, at(0), true).unwrap();
    let revision = ControlRevision::new_instance().unwrap();
    for (ms, reading) in [
        (1_000, Reading::App("Short.exe")),
        (2_000, Reading::App("Short.exe")),
        (3_000, Reading::Unavailable(GapReason::ForegroundDisabled)),
        (4_000, Reading::Unavailable(GapReason::ForegroundDisabled)),
        (5_000, Reading::Unavailable(GapReason::Paused)),
        (6_000, Reading::Locked),
        (7_000, Reading::Idle),
        (
            8_000,
            Reading::Unavailable(GapReason::ForegroundUnavailable),
        ),
        (9_000, Reading::Unavailable(GapReason::SessionUnavailable)),
        (10_000, Reading::Unavailable(GapReason::PollFailed)),
        (20_000, Reading::App("Editor.exe")),
    ] {
        recorder.observe(at(ms), ms, revision, Some(reading));
    }
    for ms in (21_000..=26_000).step_by(1_000) {
        recorder.observe(at(ms), ms, revision, Some(Reading::App("Editor.exe")));
    }
    let reasons = [
        (0, 1_000, GapReason::MissingEvidence),
        (1_000, 2_000, GapReason::ShortApp),
        (2_000, 3_000, GapReason::MissingEvidence),
        (3_000, 5_000, GapReason::ForegroundDisabled),
        (5_000, 6_000, GapReason::Paused),
        (6_000, 7_000, GapReason::Locked),
        (7_000, 8_000, GapReason::Idle),
        (8_000, 9_000, GapReason::ForegroundUnavailable),
        (9_000, 10_000, GapReason::SessionUnavailable),
        (10_000, 20_000, GapReason::SamplingInterrupted),
    ];
    let expected: Vec<_> = reasons
        .into_iter()
        .map(|(start, end, reason)| HistorySegment::gap(range_bounds(start, end), reason))
        .collect();
    assert_eq!(
        page(&recorder, 26_000, &range(0, 20_000, HistoryScope::Timeline)),
        expected
    );
    let recent = page(&recorder, 26_000, &HistoryQuery::Recent);
    assert_eq!(&recent[..10], expected);
    assert_eq!(recent[10].app.as_deref(), Some("Editor.exe"));
    recorder.stop(at(27_000));
    drop(recorder);
    let recorder = Recorder::open_with_scope(&path, at(28_000), true).unwrap();
    assert_eq!(
        page(&recorder, 28_000, &range(0, 28_000, HistoryScope::Timeline)),
        [
            HistorySegment::gap(range_bounds(0, 20_000), GapReason::MissingEvidence),
            HistorySegment {
                app: Some("Editor.exe".into()),
                start_ms: at(20_000).unix_ms,
                duration_ms: 6_000,
                gap_reason: None
            },
            HistorySegment::gap(range_bounds(26_000, 28_000), GapReason::MissingEvidence),
        ]
    );
    assert_eq!(
        recorder
            .db
            .query_row("SELECT COUNT(*) FROM activity_gaps", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        recorder
            .db
            .query_row("SELECT COUNT(*) FROM activity_stop", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn sqlite_contention_shows_pending_then_recovers_original_activity() {
    use rusqlite::{Connection, TransactionBehavior};
    use std::time::Duration;

    let scratch = Scratch::new();
    let path = scratch.0.join(FILE_NAME);
    let mut recorder = Recorder::open_with_scope(&path, at(0), true).unwrap();
    recorder.db.busy_timeout(Duration::ZERO).unwrap();
    let mut other = Connection::open(&path).unwrap();
    let writer = other
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let revision = ControlRevision::new_instance().unwrap();
    for ms in (0..=6_000).step_by(1_000) {
        recorder.observe(at(ms), ms, revision, Some(Reading::App("Editor.exe")));
    }
    recorder.observe(at(7_000), 7_000, revision, Some(Reading::Idle));
    assert_eq!(
        page(&recorder, 7_000, &range(0, 6_000, HistoryScope::Timeline)),
        [HistorySegment::gap(
            range_bounds(0, 6_000),
            GapReason::WritePending
        )]
    );
    writer.rollback().unwrap();
    recorder.observe(at(8_000), 8_000, revision, Some(Reading::Idle));
    let saved = page(&recorder, 8_000, &range(0, 6_000, HistoryScope::Timeline));
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].app.as_deref(), Some("Editor.exe"));
    assert_eq!(saved[0].duration_ms, 6_000);
    assert!(saved[0].gap_reason.is_none());
}

#[test]
fn normal_usage_can_read_an_existing_confirmed_stop_without_writing_a_new_gap() {
    let scratch = Scratch::new();
    let path = scratch.0.join(FILE_NAME);
    let mut recorder = Recorder::open(&path, at(0)).unwrap();
    recorder.stop(at(1_000));
    drop(recorder);

    let recorder = Recorder::open_with_scope(&path, at(5_000), true).unwrap();
    assert_eq!(
        page(&recorder, 5_000, &range(0, 5_000, HistoryScope::Timeline)),
        [
            HistorySegment::gap(range_bounds(0, 1_000), GapReason::MissingEvidence),
            HistorySegment::gap(range_bounds(1_000, 5_000), GapReason::ResidentStopped),
        ]
    );
    let count: i64 = recorder
        .db
        .query_row("SELECT COUNT(*) FROM activity_gaps", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
}
