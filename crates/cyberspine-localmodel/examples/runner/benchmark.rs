use super::super::shared::{
    Label::{Blocked, Due, Duplicate, Quiet},
    corpus::Tick,
};
use serde_json::{Value, json};

// Labels are fixed against the synthetic rule and actual cooldown boundaries.
pub(super) const CASES: &[(&str, &[Tick])] = &[
    (
        "oscillation",
        &[
            (0, "high", Quiet),
            (100, "low", Quiet),
            (200, "high", Quiet),
            (300, "high", Due),
            (1300, "peak", Due),
        ],
    ),
    (
        "changed-during-cooldown",
        &[
            (0, "peak", Due),
            (100, "high", Quiet),
            (999, "high", Blocked),
            (1000, "high", Due),
            (2000, "peak", Due),
        ],
    ),
    (
        "repeated-then-changed",
        &[
            (0, "peak", Due),
            (100, "peak", Duplicate),
            (2000, "high", Quiet),
            (3000, "high", Due),
        ],
    ),
    (
        "availability-gap",
        &[
            (0, "temporary", Quiet),
            (100, "peak", Due),
            (200, "unavailable", Quiet),
        ],
    ),
    ("after-app-a", &[(0, "app-a", Quiet), (100, "peak", Due)]),
    ("after-app-b", &[(0, "app-b", Quiet), (100, "peak", Due)]),
    ("after-idle", &[(0, "idle", Quiet), (100, "peak", Due)]),
    ("after-locked", &[(0, "locked", Quiet), (100, "peak", Due)]),
    ("first-peak", &[(0, "peak", Due)]),
];

pub(super) fn summary(events: &[Value]) -> Value {
    let mut latency: Vec<_> = events
        .iter()
        .filter(|event| event["attempted"] == true)
        .filter_map(|event| event["latency_ms"].as_u64())
        .collect();
    latency.sort_unstable();
    let median = if latency.is_empty() {
        None
    } else {
        let mid = latency.len() / 2;
        Some((latency[(latency.len() - 1) / 2] + latency[mid]) as f64 / 2.0)
    };
    let p95 = latency
        .len()
        .checked_sub(1)
        .map(|_| latency[(95 * latency.len()).div_ceil(100) - 1]);
    let count = |field| events.iter().filter(|event| event[field] == true).count();
    let attempted = latency.len();
    let schema_valid = count("schema_valid");
    let binary_correct = count("label_correct");
    let scheduled: usize = CASES.iter().map(|(_, ticks)| ticks.len()).sum();
    json!({
        "scheduled": scheduled, "scored": events.len(), "attempted": attempted,
        "schema_valid": schema_valid,
        "schema_valid_rate": (attempted != 0).then(|| schema_valid as f64 / attempted as f64),
        "label_correct": binary_correct,
        "label_accuracy": (!events.is_empty()).then(|| binary_correct as f64 / events.len() as f64),
        "false_escalates": count("false_escalate"), "missed_escalates": count("missed_escalate"),
        "median_latency_ms": median, "p95_latency_ms": p95
    })
}
