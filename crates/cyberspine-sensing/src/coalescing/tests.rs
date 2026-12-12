use super::*;
use cyberspine_core::{Availability, PrivacyLevel};
use serde_json::json;

fn sample(source: &str, value: u32) -> Fact {
    Fact {
        id: format!("sample-{value}"),
        source: source.into(),
        kind: "metric".into(),
        observed_at_ms: value.into(),
        valid_until_ms: None,
        privacy: PrivacyLevel::Internal,
        availability: Availability::Observed,
        dedupe_key: None,
        payload: json!({"value": value}),
    }
}

#[test]
fn edge_closes_before_accepting_next_sample() {
    let mut c = Coalescer::new(10, 1, 2).unwrap();
    c.push(7, &sample("a", 1)).unwrap();
    c.advance(9).unwrap();
    assert_eq!(c.pop(), None);
    c.push(10, &sample("a", 2)).unwrap();
    assert_eq!(c.pop().unwrap().fact, sample("a", 1));
    assert_eq!(c.pop(), None);
    c.advance(20).unwrap();
    assert_eq!(c.pop().unwrap().fact, sample("a", 2));
}

#[test]
fn burst_preserves_exact_latest_fact_and_counts() {
    let mut c = Coalescer::new(10, 1, 1).unwrap();
    for n in 0..1000 {
        c.push(1, &sample("a", n)).unwrap();
    }
    let mut last = sample("a", 999);
    last.id = "last".into();
    last.valid_until_ms = Some(1200);
    c.push(9, &last).unwrap();
    c.advance(10).unwrap();
    assert_eq!(
        c.pop(),
        Some(Emission {
            fact: last,
            suppressed: 1000
        })
    );
    assert_eq!(c.counts().suppressed, 1000);
    assert_eq!(c.pop(), None);
}

#[test]
fn repeated_state_ignores_sample_metadata_but_preserves_availability() {
    let mut c = Coalescer::new(10, 1, 2).unwrap();
    let mut fact = sample("a", 1);
    c.push(0, &fact).unwrap();
    fact.observed_at_ms = 10;
    fact.id = "new".into();
    c.push(10, &fact).unwrap();
    fact.availability = Availability::TemporarilyUnavailable;
    c.push(20, &fact).unwrap();
    c.advance(30).unwrap();
    assert_eq!(c.pop().unwrap().fact, sample("a", 1));
    assert_eq!(c.pop().unwrap().fact, fact);
    assert_eq!(c.counts().suppressed, 1);
    assert_eq!(c.counts().queue_dropped, 0);
}

#[test]
fn equal_time_touches_evict_least_recent_key() {
    let mut c = Coalescer::new(10, 2, 2).unwrap();
    for key in ["a", "b", "a", "c"] {
        c.push(1, &sample(key, 1)).unwrap();
        assert!(c.entries.len() <= 2);
    }
    c.advance(10).unwrap();
    assert_eq!(c.pop().unwrap().fact.source, "a");
    assert_eq!(c.pop().unwrap().fact.source, "c");
    assert_eq!(c.counts().evictions, 1);
    assert_eq!(c.counts().pending_dropped, 1);
}

#[test]
fn overflow_keeps_fifo_and_allows_retry() {
    let mut c = Coalescer::new(10, 2, 1).unwrap();
    c.push(1, &sample("a", 1)).unwrap();
    for now in 1..=100 {
        c.push(now * 10, &sample("b", 2)).unwrap();
        assert_eq!(c.ready.len(), 1);
    }
    assert_eq!(c.counts().queue_dropped, 99);
    assert_eq!(c.pop().unwrap().fact.source, "a");
    c.advance(1010).unwrap();
    assert_eq!(c.pop().unwrap().fact.source, "b");
}

#[test]
fn regression_is_atomic_even_at_clock_extremes() {
    let mut c = Coalescer::new(i64::MAX, 1, 2).unwrap();
    c.push(i64::MIN, &sample("a", 1)).unwrap();
    c.advance(0).unwrap();
    assert_eq!(
        c.push(-1, &sample("b", 2)),
        Err(CoalesceError::ClockRegressed)
    );
    c.push(0, &sample("a", 3)).unwrap();
    c.advance(i64::MAX).unwrap();
    assert_eq!(c.advance(i64::MIN), Err(CoalesceError::ClockRegressed));
    assert_eq!(c.pop().unwrap().fact, sample("a", 1));
    assert_eq!(c.pop().unwrap().fact, sample("a", 3));
    assert_eq!(c.counts(), Counts::default());
}

#[test]
fn replay_is_deterministic_and_kinds_are_independent() {
    fn replay() -> (Vec<Emission>, Counts) {
        let mut c = Coalescer::new(10, 3, 4).unwrap();
        for n in 0..50 {
            let mut f = sample("shared", n);
            if n % 2 == 0 {
                f.kind = "foreground_app".into();
                f.payload = json!({"app":"Editor.exe"});
            }
            c.push(n.into(), &f).unwrap();
        }
        c.advance(50).unwrap();
        (std::iter::from_fn(|| c.pop()).collect(), c.counts())
    }
    let result = replay();
    assert_eq!(result.0.len(), 4);
    assert_eq!(result.0[0].fact.kind, "foreground_app");
    assert_eq!(result.0[1].fact.kind, "metric");
    assert_eq!(result, replay());
}

#[test]
fn invalid_and_oversized_inputs_do_not_advance_time() {
    for (window, keys, queue) in [
        (0, 1, 1),
        (-1, 1, 1),
        (1, 0, 1),
        (1, 1, 0),
        (1, usize::MAX, 1),
        (1, 1, usize::MAX),
    ] {
        assert!(matches!(
            Coalescer::new(window, keys, queue),
            Err(CoalesceError::InvalidConfig)
        ));
    }
    let mut c = Coalescer::new(10, 1, 1).unwrap();
    assert_eq!(c.push(10, &sample("", 1)), Err(CoalesceError::InvalidFact));
    let mut f = sample("a", 1);
    f.payload = Value::String("x".repeat(16384));
    assert_eq!(c.push(10, &f), Err(CoalesceError::FactTooLarge));
    f.payload = Value::Null;
    for _ in 0..64 {
        f.payload = Value::Array(vec![f.payload]);
    }
    assert_eq!(c.push(10, &f), Err(CoalesceError::FactTooLarge));
    c.advance(0).unwrap();
    assert!(c.entries.is_empty());
}

#[test]
fn transient_change_returning_to_last_output_is_silent() {
    let mut c = Coalescer::new(10, 1, 2).unwrap();
    c.push(0, &sample("a", 1)).unwrap();
    c.push(10, &sample("a", 2)).unwrap();
    c.push(11, &sample("a", 1)).unwrap();
    c.advance(20).unwrap();
    assert_eq!(c.pop().unwrap().fact, sample("a", 1));
    assert_eq!(c.pop(), None);
    assert_eq!(c.counts().suppressed, 2);
}

#[test]
fn measured_session_reconciles_all_reasons_without_exporting_fact_content() {
    use crate::measurement::MeasurementLedger;
    let mut ledger = MeasurementLedger::default();
    ledger.set_enabled(1, true).unwrap();
    let mut c = Coalescer::new(10, 2, 1).unwrap();
    let mut fact = sample("source-canary", 1);
    fact.payload = json!({"title": "payload-canary", "label": "label-canary"});
    c.push(0, &fact).unwrap();
    assert_eq!(c.event_counts().seen(), 0); // pending
    c.push(1, &fact).unwrap(); // replaces first
    c.push(10, &fact).unwrap(); // queues first window
    c.advance(20).unwrap(); // unchanged
    for kind in ["a", "b", "c"] {
        fact.kind = kind.into();
        c.push(20, &fact).unwrap();
    }
    // Evicted one idle key and one pending key. The FIFO is still full.
    c.advance(30).unwrap();
    assert_eq!(c.push(29, &fact), Err(CoalesceError::ClockRegressed));
    assert_eq!(c.pop().unwrap().fact.payload, fact.payload);
    assert_eq!(c.pop(), None);
    let row = ledger.source_mut(1).unwrap();
    row.events = c.event_counts();
    let summary = ledger.summary();
    let events = summary[1].events;
    assert_eq!(
        events,
        EventCounts {
            emitted: 1,
            replaced: 1,
            unchanged: 1,
            pending_evicted: 1,
            queue_full: 2,
        }
    );
    assert_eq!(events.seen(), 6);
    assert_eq!(
        events.seen(),
        events.emitted + events.coalesced() + events.dropped()
    );
    assert_eq!(events.coalesced(), c.counts().suppressed);
    assert_eq!(
        events.dropped(),
        c.counts().pending_dropped + c.counts().queue_dropped
    );
    assert_eq!(c.counts().evictions, 2);
    assert_eq!(summary[0].events.seen(), 0);
    assert!(!serde_json::to_string(&summary).unwrap().contains("canary"));
    assert!(!format!("{summary:?}").contains("canary"));
}
