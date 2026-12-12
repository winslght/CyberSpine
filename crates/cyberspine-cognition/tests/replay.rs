#[path = "replay/mod.rs"]
mod shared;
use shared::*;

#[test]
fn labeled_replay() {
    let mut metrics = Metrics::default();
    for &(case, ticks) in corpus::CASES {
        let previous = metrics.mismatches;
        replay(&mut Baseline, ticks, &mut metrics);
        if previous != metrics.mismatches {
            eprintln!("{case}: {} mismatches", metrics.mismatches - previous);
        }
    }
    println!("{metrics:?}");
    assert_eq!(
        metrics,
        Metrics {
            due: 8,
            escalated: 8,
            suppressed: 2,
            schema_rejected: 1,
            evidence_rejected: 1,
            privacy_rejected: 1,
            offline: 1,
            ..Metrics::default()
        }
    );
}

#[test]
fn scoring_distinguishes_misses_repeats_and_false_alarms() {
    let mut metrics = Metrics::default();
    replay(
        &mut Baseline,
        &[
            (0, "low", Label::Due),
            (100, "peak", Label::Duplicate),
            (200, "low", Label::Quiet),
            (1100, "high", Label::Quiet),
            (1200, "high", Label::Quiet),
        ],
        &mut metrics,
    );
    assert_eq!(
        metrics,
        Metrics {
            due: 1,
            escalated: 2,
            missed: 1,
            repeated: 1,
            false_escalations: 1,
            mismatches: 3,
            ..Metrics::default()
        }
    );
}
