use super::*;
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
    last_escalation: Option<(TimestampMs, BTreeSet<u64>)>,
}

impl CognitionLoop {
    pub fn new(limits: Limits, cooldown: Duration) -> Self {
        Self {
            limits,
            cooldown,
            summary: None,
            last_escalation: None,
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
            None => Outcome::Quiet,
            Some(escalation) => {
                let cited: Vec<_> = snapshot
                    .facts
                    .iter()
                    .filter(|fact| escalation.evidence_fact_ids.contains(&fact.id))
                    .collect();
                let values = cited.iter().map(|fact| fingerprint(fact)).collect();
                match &self.last_escalation {
                    Some((_, previous)) if previous == &values => Outcome::Quiet,
                    Some((at, _))
                        if now < *at
                            || Duration::from_millis(now.abs_diff(*at)) < self.cooldown =>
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
                        self.last_escalation = Some((now, values));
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
fn fingerprint(fact: &Fact) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        &fact.source,
        &fact.kind,
        std::mem::discriminant(&fact.availability),
        &fact.payload,
    )
        .hash(&mut hasher);
    hasher.finish()
}
