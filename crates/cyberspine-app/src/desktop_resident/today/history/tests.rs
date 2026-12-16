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
fn empty_failed_and_outside_retention_have_no_invented_counts() {
    let scratch = Scratch::new();
    let mut recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(0)).unwrap();
    let day = day_start(at(0)).unwrap();
    assert_eq!(
        recorder.history(at(1000), &SUMMARY),
        Some(HistoryReply::NoRecords {
            bounds: HistoryBounds {
                day_start_ms: day,
                retained_from_day_start_ms: day
            },
        })
    );
    let prior = HistoryQuery::Summary {
        day_start_ms: Some(day - DAY_MS),
    };
    assert_eq!(
        recorder.history(at(1000), &prior),
        Some(HistoryReply::OutsideRetention {
            bounds: HistoryBounds {
                day_start_ms: day - DAY_MS,
                retained_from_day_start_ms: day
            },
        })
    );
    recorder.failed = true;
    assert_eq!(recorder.history(at(1000), &SUMMARY), None);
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

    let recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(DAY_MS)).unwrap();
    assert_eq!(
        page(&recorder, HistoryScope::Recorded, None, 1, at(DAY_MS)),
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
