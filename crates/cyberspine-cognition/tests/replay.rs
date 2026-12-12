#[path = "replay/corpus.rs"]
mod corpus;

use cyberspine_cognition::*;
use cyberspine_core::{Availability, ContextSnapshot, Fact, PrivacyLevel, TimestampMs};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
enum Label {
    Quiet,
    Due,
    Duplicate,
    Blocked,
    Reject(Error),
}

fn snapshot(now: TimestampMs, token: &str) -> ContextSnapshot {
    let kind = match token {
        "active" | "idle" | "locked" => "session",
        "app-a" | "app-b" => "foreground",
        _ => "load",
    };
    let availability = match token {
        "temporary" => Availability::TemporarilyUnavailable,
        "unavailable" => Availability::Unavailable,
        _ => Availability::Observed,
    };
    ContextSnapshot {
        generated_at_ms: now,
        valid_until_ms: now + 1,
        facts: vec![Fact {
            id: format!("sample-{now}"),
            source: "synthetic".into(),
            kind: kind.into(),
            observed_at_ms: now,
            valid_until_ms: Some(now + 1),
            privacy: if token == "private" {
                PrivacyLevel::Sensitive
            } else {
                PrivacyLevel::Internal
            },
            availability,
            dedupe_key: None,
            payload: token.into(),
        }],
        hypotheses: vec![],
        suppressed_fact_count: 0,
    }
}

struct Baseline;

impl LocalMind for Baseline {
    fn perceive(&mut self, input: LocalMindInput<'_>) -> Result<LocalMindOutput, Error> {
        let fact = &input.snapshot.facts[0];
        let value = fact.payload.as_str().ok_or(Error::InvalidSnapshot)?;
        if value == "offline" {
            return Err(Error::ProviderUnavailable);
        }
        let ask = matches!(value, "peak" | "bad-id")
            || (value == "high" && input.prior_summary == Some("high"));
        Ok(LocalMindOutput {
            summary: if value == "bad-summary" {
                String::new()
            } else {
                value.into()
            },
            hypotheses: vec![],
            escalation: ask.then(|| Escalation {
                question: "Review load?".into(),
                evidence_fact_ids: vec![if value == "bad-id" {
                    "missing".into()
                } else {
                    fact.id.clone()
                }],
                confidence_milli: 800,
            }),
            intent: Intent::NoActionAuthority,
        })
    }
}

#[derive(Default)]
struct Brain {
    calls: usize,
}

impl TopBrain for Brain {
    fn plan(&mut self, _: TopBrainRequest<'_>) -> Result<TopBrainResponse, Error> {
        self.calls += 1;
        Ok(TopBrainResponse {
            plan: "Review trend".into(),
            proposals: vec![],
            intent: Intent::NoActionAuthority,
        })
    }
}

#[derive(Default, Debug, PartialEq)]
struct Metrics {
    due: usize,
    escalated: usize,
    missed: usize,
    repeated: usize,
    false_escalations: usize,
    suppressed: usize,
    schema_rejected: usize,
    evidence_rejected: usize,
    privacy_rejected: usize,
    offline: usize,
    mismatches: usize,
}

impl Metrics {
    fn record(&mut self, label: Label, result: &Result<Outcome, Error>) {
        let sent = matches!(result, Ok(Outcome::Escalated(_)));
        self.escalated += usize::from(sent);
        match result {
            Ok(Outcome::Suppressed) => self.suppressed += 1,
            Err(Error::InvalidOutput | Error::LimitExceeded) => self.schema_rejected += 1,
            Err(Error::InvalidEvidence) => self.evidence_rejected += 1,
            Err(Error::Privacy) => self.privacy_rejected += 1,
            Err(Error::ProviderUnavailable) => self.offline += 1,
            _ => {}
        }
        if sent && !matches!(label, Label::Due | Label::Duplicate) {
            self.false_escalations += 1;
        }
        let matched = match label {
            Label::Due => {
                self.due += 1;
                self.missed += usize::from(!sent);
                sent
            }
            Label::Duplicate => {
                self.repeated += usize::from(sent);
                matches!(result, Ok(Outcome::Quiet))
            }
            Label::Quiet => matches!(result, Ok(Outcome::Quiet)),
            Label::Blocked => matches!(result, Ok(Outcome::Suppressed)),
            Label::Reject(error) => result.as_ref().err() == Some(&error),
        };
        self.mismatches += usize::from(!matched);
    }
}

fn replay(mind: &mut dyn LocalMind, ticks: &[corpus::Tick], metrics: &mut Metrics) {
    let mut state = CognitionLoop::new(Limits::default(), Duration::from_secs(1));
    let mut brain = Brain::default();
    for &(now, token, label) in ticks {
        let before = state.clone();
        let calls = brain.calls;
        let result = state
            .step(now, &snapshot(now, token), mind, &mut brain)
            .map(|step| step.outcome);
        if result.is_err() {
            assert!(state == before);
        }
        assert_eq!(
            brain.calls - calls,
            usize::from(matches!(result, Ok(Outcome::Escalated(_))))
        );
        metrics.record(label, &result);
    }
}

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
