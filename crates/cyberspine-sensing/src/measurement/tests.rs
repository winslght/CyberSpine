use super::*;

#[test]
fn poll_edges_are_exclusive_and_sub_microseconds_are_preserved() {
    let mut row = SourceSummary::default();
    row.record_poll(Duration::ZERO);
    let mut total = 0;
    for (i, edge) in [100_000, 500_000, 1_000_000, 5_000_000, 10_000_000]
        .into_iter()
        .enumerate()
    {
        for ns in [edge - 1, edge, edge + 1] {
            let mut expected = row.poll_buckets;
            expected[i + usize::from(ns >= edge)] += 1;
            row.record_poll(Duration::from_nanos(ns));
            total += ns;
            assert_eq!(row.poll_buckets, expected);
            assert_eq!(row.poll_ns, total);
        }
    }
    assert_eq!(row.poll_buckets, [2, 3, 3, 3, 3, 2]);
    assert_eq!(row.events.seen(), 0);
}

#[test]
fn full_ledger_rejects_overflow_without_aliasing_or_eviction() {
    let mut ledger = MeasurementLedger::default();
    for slot in 0..SOURCE_CAP {
        ledger.set_enabled(slot, true).unwrap();
        let row = ledger.source_mut(slot).unwrap();
        row.record_poll(Duration::from_nanos(slot as u64 + 1));
        row.events.record(Outcome::Emitted);
        ledger.set_enabled(slot, true).unwrap();
    }
    let full = ledger.summary();
    for slot in [SOURCE_CAP, usize::MAX] {
        assert_eq!(ledger.set_enabled(slot, true), Err(SourceLimit));
        assert_eq!(ledger.set_enabled(slot, false), Err(SourceLimit));
        assert!(ledger.source_mut(slot).is_none());
    }
    assert_eq!(ledger.summary(), full);
    for (i, row) in full.iter().enumerate() {
        assert_eq!(row.poll_ns, i as u64 + 1);
        assert_eq!(row.events.seen(), 1);
    }
}

#[test]
fn disable_erases_measurements_and_reenable_starts_empty() {
    let mut ledger = MeasurementLedger::default();
    let empty = [SourceSummary::default(); SOURCE_CAP];
    assert_eq!(ledger.summary(), empty);
    assert!(ledger.source_mut(0).is_none());
    ledger.set_enabled(0, true).unwrap();
    assert_eq!(ledger.summary(), empty);
    let row = ledger.source_mut(0).unwrap();
    row.events.record(Outcome::QueueFull);
    row.record_poll(Duration::from_secs(1));
    assert_ne!(ledger.summary(), empty);
    ledger.set_enabled(0, false).unwrap();
    assert!(ledger.source_mut(0).is_none());
    assert_eq!(ledger.summary(), empty);
    ledger.set_enabled(0, true).unwrap();
    assert_eq!(ledger.summary(), empty);
}

#[test]
fn all_counters_and_derived_sums_saturate_and_projection_stays_bounded() {
    let max = u64::MAX;
    let mut row = SourceSummary {
        events: EventCounts {
            emitted: max,
            replaced: max,
            unchanged: max,
            pending_evicted: max,
            queue_full: max,
        },
        poll_buckets: [max; 6],
        poll_ns: max - 1,
    };
    let before = row.events;
    for outcome in [
        Outcome::Emitted,
        Outcome::Replaced,
        Outcome::Unchanged,
        Outcome::PendingEvicted,
        Outcome::QueueFull,
    ] {
        row.events.record(outcome);
    }
    assert_eq!(row.events, before);
    assert_eq!(
        (before.seen(), before.coalesced(), before.dropped()),
        (max, max, max)
    );
    row.record_poll(Duration::from_nanos(2));
    assert_eq!(row.poll_ns, max);
    row.poll_ns = 0;
    row.record_poll(Duration::MAX);
    assert_eq!(row.poll_ns, max);
    assert_eq!(row.poll_buckets, [max; 6]);
    let full = [row; SOURCE_CAP];
    assert!(std::mem::size_of_val(&full) <= 3072);
    assert!(serde_json::to_vec(&full).unwrap().len() <= 12 * 1024);
}
