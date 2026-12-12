pub mod corpus;

use cyberspine_cognition::*;
use cyberspine_core::{Availability, ContextSnapshot, Fact, PrivacyLevel, TimestampMs};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub enum Label {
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

pub struct Baseline;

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
    fn plan(&mut self, request: TopBrainRequest<'_>) -> Result<TopBrainResponse, Error> {
        self.calls += 1;
        Ok(TopBrainResponse {
            expires_at_ms: request.requested_at_ms + 1000,
            claims: vec![Claim {
                availability: request.evidence[0].availability,
                evidence_fact_ids: request.escalation.evidence_fact_ids.clone(),
            }],
            recommendations: vec![],
            plan: "Review trend".into(),
            proposals: vec![],
            intent: Intent::NoActionAuthority,
        })
    }
}

#[derive(Default, Debug, PartialEq)]
pub struct Metrics {
    pub due: usize,
    pub escalated: usize,
    pub missed: usize,
    pub repeated: usize,
    pub false_escalations: usize,
    pub suppressed: usize,
    pub schema_rejected: usize,
    pub evidence_rejected: usize,
    pub privacy_rejected: usize,
    pub offline: usize,
    pub mismatches: usize,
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

pub struct Timeline {
    state: CognitionLoop,
    brain: Brain,
}

impl Timeline {
    pub fn new() -> Self {
        Self {
            state: CognitionLoop::new(Limits::default(), Duration::from_secs(1)),
            brain: Brain::default(),
        }
    }

    pub fn step(
        &mut self,
        mind: &mut dyn LocalMind,
        (now, token, label): corpus::Tick,
        metrics: &mut Metrics,
    ) -> Result<Outcome, Error> {
        let state = &mut self.state;
        let brain = &mut self.brain;
        let before = state.clone();
        let calls = brain.calls;
        let result = state
            .step(now, &snapshot(now, token), mind, brain)
            .map(|step| step.outcome);
        if result.is_err() {
            assert_eq!(state.summary(), before.summary());
        }
        assert_eq!(
            brain.calls - calls,
            usize::from(matches!(result, Ok(Outcome::Escalated(_))))
        );
        metrics.record(label, &result);
        result
    }
}

pub fn replay(mind: &mut dyn LocalMind, ticks: &[corpus::Tick], metrics: &mut Metrics) {
    let mut timeline = Timeline::new();
    for &tick in ticks {
        let _ = timeline.step(mind, tick, metrics);
    }
}
