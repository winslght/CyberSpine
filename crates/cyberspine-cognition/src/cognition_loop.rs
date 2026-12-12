use super::*;
use cyberspine_core::Availability;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Quiet,
    Suppressed,
    Escalated(TopBrainResponse),
}

#[derive(Debug, PartialEq)]
pub struct Step {
    pub local: LocalMindOutput,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CognitionLoop {
    limits: Limits,
    cooldown: Duration,
    summary: Option<String>,
    last_escalation_ms: Option<TimestampMs>,
    active_evidence: BTreeSet<Fingerprint>,
}

impl CognitionLoop {
    pub fn new(limits: Limits, cooldown: Duration) -> Self {
        Self {
            limits,
            cooldown,
            summary: None,
            last_escalation_ms: None,
            active_evidence: BTreeSet::new(),
        }
    }

    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    /// Caller supplies time. Only commit a tick after all required calls validate.
    pub fn step(
        &mut self,
        now: TimestampMs,
        snapshot: &ContextSnapshot,
        mind: &mut dyn LocalMind,
        brain: &mut dyn TopBrain,
    ) -> Result<Step, Error> {
        let evidence = Evidence::check(snapshot, now)?;
        let local = mind.perceive(LocalMindInput {
            snapshot,
            prior_summary: self.summary(),
            limits: self.limits,
        })?;
        evidence.check_output(&local, self.limits)?;

        let outcome = match &local.escalation {
            None => {
                // Only observed change on a cited stream can end an episode.
                // Missing data and unrelated quiet ticks are not recovery.
                if !self.active_evidence.is_empty() {
                    let observed: BTreeSet<_> = snapshot
                        .facts
                        .iter()
                        .filter(|fact| fact.availability == Availability::Observed)
                        .map(fingerprint)
                        .collect();
                    if self.active_evidence.iter().any(|prior| {
                        !observed.contains(prior)
                            && observed
                                .iter()
                                .any(|current| current.stream == prior.stream)
                    }) {
                        self.active_evidence.clear();
                    }
                }
                Outcome::Quiet
            }
            Some(escalation) => {
                let cited: Vec<_> = snapshot
                    .facts
                    .iter()
                    .filter(|fact| escalation.evidence_fact_ids.contains(&fact.id))
                    .collect();
                let values = cited.iter().map(|fact| fingerprint(fact)).collect();
                match self.last_escalation_ms {
                    Some(_) if self.active_evidence == values => Outcome::Quiet,
                    Some(at)
                        if now < at || Duration::from_millis(now.abs_diff(at)) < self.cooldown =>
                    {
                        Outcome::Suppressed
                    }
                    _ => {
                        let response = brain.plan(TopBrainRequest {
                            escalation,
                            evidence: cited,
                            limits: self.limits,
                        })?;
                        response.validate(self.limits)?;
                        self.last_escalation_ms = Some(now);
                        self.active_evidence = values;
                        Outcome::Escalated(response)
                    }
                }
            }
        };
        self.summary = Some(local.summary.clone());
        Ok(Step { local, outcome })
    }
}

// In-process noise suppression only. Ignore sample IDs, ordering and timestamps.
// Never use this digest for identity, authorization or audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Fingerprint {
    stream: u64,
    value: u64,
}

fn fingerprint(fact: &Fact) -> Fingerprint {
    let mut hasher = DefaultHasher::new();
    (&fact.source, &fact.kind).hash(&mut hasher);
    let stream = hasher.finish();
    (std::mem::discriminant(&fact.availability), &fact.payload).hash(&mut hasher);
    Fingerprint {
        stream,
        value: hasher.finish(),
    }
}
