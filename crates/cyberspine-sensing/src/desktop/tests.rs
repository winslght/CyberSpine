use super::*;

#[test]
fn idle_bucket_boundaries_and_tick_wrap() {
    use IdleBucket::*;

    for (elapsed_ms, expected) in [
        (0, Active),
        (59_999, Active),
        (60_000, OneToFiveMinutes),
        (299_999, OneToFiveMinutes),
        (300_000, FiveToThirtyMinutes),
        (1_799_999, FiveToThirtyMinutes),
        (1_800_000, ThirtyMinutesOrMore),
        (i32::MAX as u32, ThirtyMinutesOrMore),
    ] {
        // Use a starting tick near the rollover to exercise wraparound as well.
        let last = u32::MAX - 10;
        let seconds = elapsed_idle_seconds(last.wrapping_add(elapsed_ms), last).unwrap();
        assert_eq!(IdleBucket::from_seconds(seconds), expected, "{elapsed_ms}");
    }
    for (now, last) in [(9, 10), (0x8000_0000, 0)] {
        assert_eq!(
            elapsed_idle_seconds(now, last),
            Err(PollUnavailable::TemporarilyUnavailable)
        );
    }
}
use std::collections::VecDeque;

#[derive(Default)]
struct FakeSource {
    apps: VecDeque<Result<String, PollUnavailable>>,
    idle: VecDeque<Result<u32, PollUnavailable>>,
}

impl PollSource for FakeSource {
    fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
        self.apps.pop_front().expect("unexpected foreground poll")
    }

    fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
        self.idle.pop_front().expect("unexpected idle poll")
    }
}

const FOREGROUND: PollSelection = PollSelection {
    foreground: true,
    idle: false,
};
const IDLE: PollSelection = PollSelection {
    foreground: false,
    idle: true,
};
const BOTH: PollSelection = PollSelection {
    foreground: true,
    idle: true,
};

fn foreground(apps: impl IntoIterator<Item = &'static str>) -> DesktopAdapter<FakeSource> {
    DesktopAdapter::new(
        FakeSource {
            apps: apps.into_iter().map(|app| Ok(app.into())).collect(),
            ..FakeSource::default()
        },
        100,
        30,
        120,
    )
    .unwrap()
}

fn poll(
    adapter: &mut DesktopAdapter<FakeSource>,
    time: TimestampMs,
    enabled: PollSelection,
) -> Vec<Fact> {
    adapter.poll(time, 10_000 + time, enabled).unwrap()
}

#[test]
fn rapid_alt_tab_emits_at_most_one_foreground_change_per_window() {
    let apps = (0..100).map(|index| if index % 2 == 0 { "A.exe" } else { "B.exe" });
    let mut adapter = foreground(apps.chain(["C.exe"; 11]));
    let mut events = Vec::new();
    for index in 0..=110 {
        let facts = poll(&mut adapter, index * 10, FOREGROUND);
        if index % 10 != 0 {
            assert!(facts.is_empty());
        }
        events.extend(facts);
    }
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].payload, json!({"app": "B.exe"}));
    assert_eq!(events[0].observed_at_ms, 10_090);
    assert_eq!(events[1].payload, json!({"app": "C.exe"}));
}

#[test]
fn same_app_and_within_window_round_trip_emit_nothing_after_first_observation() {
    let mut adapter = foreground(["A.exe", "A.exe", "B.exe", "A.exe", "A.exe", "A.exe"]);
    assert!(poll(&mut adapter, 0, FOREGROUND).is_empty());
    assert_eq!(
        poll(&mut adapter, 100, FOREGROUND)[0].payload,
        json!({"app": "A.exe"})
    );
    for time in [120, 140, 200, 300] {
        assert!(poll(&mut adapter, time, FOREGROUND).is_empty());
    }
}

#[test]
fn idle_bucket_changes_once_at_each_observed_crossing_and_rearms() {
    let readings = [0, 29, 30, 31, 119, 120, 200, 0, 30, 120, 30, 0];
    let mut adapter = DesktopAdapter::new(
        FakeSource {
            idle: readings.into_iter().map(Ok).collect(),
            ..FakeSource::default()
        },
        100,
        30,
        120,
    )
    .unwrap();
    let events: Vec<_> = (0..readings.len() as i64)
        .flat_map(|time| poll(&mut adapter, time, IDLE))
        .collect();
    let expected = [
        (0, "active"),
        (2, "idle"),
        (5, "away"),
        (7, "active"),
        (8, "idle"),
        (9, "away"),
        (10, "idle"),
        (11, "active"),
    ];
    assert_eq!(events.len(), expected.len());
    for (fact, (time, bucket)) in events.iter().zip(expected) {
        assert_eq!(fact.kind, IDLE_STATE);
        assert_eq!(fact.observed_at_ms, 10_000 + time);
        assert_eq!(fact.payload, json!({"bucket": bucket}));
        assert_eq!(fact.privacy, PrivacyLevel::Internal);
        assert_eq!(fact.availability, Availability::Observed);
    }
}

#[test]
fn foreground_payload_is_only_a_sanitized_utf8_bounded_basename() {
    let unicode_app = format!("C:\\Private\\A\u{1b}\n\u{85}{}", "é".repeat(128));
    let mut adapter = DesktopAdapter::new(
        FakeSource {
            apps: [Ok(unicode_app.clone()), Ok(unicode_app)].into(),
            ..FakeSource::default()
        },
        100,
        30,
        120,
    )
    .unwrap();
    assert!(poll(&mut adapter, 0, FOREGROUND).is_empty());
    let facts = poll(&mut adapter, 100, FOREGROUND);
    let fact = &facts[0];
    let basename = format!("A{}", "é".repeat(63));
    assert_eq!(fact.payload, json!({"app": basename}));
    assert_eq!(fact.source, "win.foreground_app");
    assert_eq!(fact.privacy, PrivacyLevel::Sensitive);
    assert_eq!(fact.dedupe_key, None);
    assert!(!fact.id.contains(&basename));
    fact.validate().unwrap();
    for invalid in ["C:\\", "/\t", ".", "..", "C:Code.exe"] {
        assert_eq!(sanitize_app(invalid), None);
    }
}

#[test]
fn failures_discard_pending_app_and_publish_only_unknown_until_recovery() {
    use PollUnavailable::{TemporarilyUnavailable as Temporary, Unavailable};
    let mut adapter = DesktopAdapter::new(
        FakeSource {
            apps: [
                Ok("Pending.exe".into()),
                Err(Temporary),
                Err(Temporary),
                Err(Unavailable),
                Ok("Recovered.exe".into()),
                Ok("Recovered.exe".into()),
            ]
            .into(),
            idle: [
                Ok(0),
                Err(Temporary),
                Err(Temporary),
                Err(Unavailable),
                Ok(0),
                Ok(0),
            ]
            .into(),
        },
        100,
        30,
        120,
    )
    .unwrap();
    assert_eq!(poll(&mut adapter, 0, BOTH)[0].kind, IDLE_STATE);
    let unknown = poll(&mut adapter, 100, BOTH);
    assert_eq!(unknown.len(), 2);
    for fact in unknown {
        assert_eq!(fact.availability, Availability::TemporarilyUnavailable);
        assert_eq!(fact.payload, json!({}));
    }
    assert!(poll(&mut adapter, 200, BOTH).is_empty());
    let unavailable = poll(&mut adapter, 300, BOTH);
    assert_eq!(unavailable.len(), 2);
    for fact in unavailable {
        assert_eq!(fact.availability, Availability::Unavailable);
        assert_eq!(fact.payload, json!({}));
    }
    assert_eq!(
        poll(&mut adapter, 400, BOTH)[0].payload,
        json!({"bucket": "active"})
    );
    assert_eq!(
        poll(&mut adapter, 500, BOTH)[0].payload,
        json!({"app": "Recovered.exe"})
    );
}

#[test]
fn disabled_sensors_skip_source_calls_and_forget_previous_samples() {
    let mut adapter = DesktopAdapter::new(
        FakeSource {
            apps: [
                Ok("Before.exe".into()),
                Ok("After.exe".into()),
                Ok("After.exe".into()),
            ]
            .into(),
            idle: [Ok(0), Ok(0)].into(),
        },
        100,
        30,
        120,
    )
    .unwrap();
    assert!(poll(&mut adapter, 0, PollSelection::default()).is_empty());
    assert!(poll(&mut adapter, 1, FOREGROUND).is_empty());
    assert_eq!(
        poll(&mut adapter, 100, IDLE)[0].payload,
        json!({"bucket": "active"})
    );
    assert!(poll(&mut adapter, 200, FOREGROUND).is_empty());
    let facts = poll(&mut adapter, 300, BOTH);
    assert_eq!(facts.len(), 2);
    assert_eq!(facts[0].payload, json!({"app": "After.exe"}));
    assert_eq!(facts[1].payload, json!({"bucket": "active"}));
    assert!(adapter.source.apps.is_empty() && adapter.source.idle.is_empty());
}

#[test]
fn regressed_monotonic_time_skips_source_and_wall_clock_can_move_backwards() {
    let mut adapter = foreground(["A.exe", "A.exe"]);
    assert!(adapter.poll(50, 1000, FOREGROUND).unwrap().is_empty());
    assert_eq!(
        adapter.poll(49, 1001, FOREGROUND),
        Err(CoalesceError::ClockRegressed)
    );
    let events = adapter.poll(100, 950, FOREGROUND).unwrap();
    assert_eq!(events[0].observed_at_ms, 1000);
    assert!(adapter.source.apps.is_empty());
}

#[test]
fn invalid_thresholds_or_window_reject_configuration() {
    for (window, idle, away) in [(0, 30, 120), (100, 0, 120), (100, 30, 30), (100, 30, 29)] {
        assert!(matches!(
            DesktopAdapter::new(FakeSource::default(), window, idle, away),
            Err(CoalesceError::InvalidConfig)
        ));
    }
}
