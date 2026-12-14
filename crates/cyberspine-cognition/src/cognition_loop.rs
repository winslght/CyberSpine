use super::*;
use crate::wake_gate::{CoarseContext, CoarseDecision, WakeExplanation};
use std::collections::BTreeMap;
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

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Backoff {
    delay_ms: TimestampMs,
    retry_at: Option<TimestampMs>,
}

impl Backoff {
    pub(crate) fn blocked(&self, now: TimestampMs) -> bool {
        self.retry_at.is_some_and(|at| now < at)
    }

    pub(crate) fn fail(&mut self, now: TimestampMs) {
        self.delay_ms = (self.delay_ms * 2).clamp(1_000, 60_000);
        self.retry_at = Some(now.saturating_add(self.delay_ms));
    }
}

const DISMISSAL_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CognitionLoop {
    limits: Limits,
    cooldown: Duration,
    summary: Option<String>,
    dismissed_at_by_kind: BTreeMap<String, TimestampMs>,
    last_dismissal_clock_ms: Option<TimestampMs>,
    last_escalation_ms: Option<TimestampMs>,
    active_evidence: BTreeSet<Fingerprint>,
    recovering: BTreeMap<u64, TimestampMs>,
    local_retry: Backoff,
    brain_retry: Backoff,
}

impl CognitionLoop {
    pub fn new(limits: Limits, cooldown: Duration) -> Self {
        Self {
            limits,
            cooldown,
            summary: None,
            dismissed_at_by_kind: BTreeMap::new(),
            last_dismissal_clock_ms: None,
            last_escalation_ms: None,
            active_evidence: BTreeSet::new(),
            recovering: BTreeMap::new(),
            local_retry: Backoff::default(),
            brain_retry: Backoff::default(),
        }
    }

    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    /// Record a confirmed dismissal using the proposal's `action_kind` and caller time.
    pub fn record_dismissal(&mut self, action_kind: &str, now: TimestampMs) {
        self.expire_dismissals(now);
        self.dismissed_at_by_kind
            .insert(action_kind.to_owned(), now);
    }

    /// Check before proposing an action kind, using the same clock as dismissal.
    /// A dismissal suppresses that kind for 60 seconds. Clock rollback clears cooldowns.
    pub fn allows_proposal(&mut self, action_kind: &str, now: TimestampMs) -> bool {
        self.expire_dismissals(now);
        !self.dismissed_at_by_kind.contains_key(action_kind)
    }

    fn expire_dismissals(&mut self, now: TimestampMs) {
        if self.last_dismissal_clock_ms.is_some_and(|last| now < last) {
            self.dismissed_at_by_kind.clear();
        }
        self.last_dismissal_clock_ms = Some(now);
        self.dismissed_at_by_kind.retain(|_, dismissed_at| {
            Duration::from_millis(now.abs_diff(*dismissed_at)) < DISMISSAL_COOLDOWN
        });
    }

    fn observe_quiet(&mut self, snapshot: &ContextSnapshot) {
        if self.active_evidence.is_empty() {
            return;
        }
        // Ambiguous snapshots (multiple readings for a stream) cannot prove recovery.
        let mut readings = BTreeMap::new();
        for fact in &snapshot.facts {
            let current = fingerprint(fact);
            if self
                .active_evidence
                .iter()
                .any(|p| p.stream == current.stream)
            {
                let changed = fact.availability == Availability::Observed
                    && !self.active_evidence.contains(&current)
                    && self
                        .last_escalation_ms
                        .is_some_and(|at| fact.observed_at_ms > at);
                readings
                    .entry(current.stream)
                    .and_modify(|entry| *entry = None)
                    .or_insert(changed.then_some(fact.observed_at_ms));
            }
        }
        let mut changed: BTreeMap<_, _> = readings
            .into_iter()
            .filter_map(|(stream, at)| Some((stream, at?)))
            .collect();
        if changed
            .iter()
            .any(|(stream, at)| self.recovering.get(stream).is_some_and(|last| at > last))
        {
            self.active_evidence.clear();
            changed.clear();
        }
        self.recovering = changed;
    }

    /// Caller supplies time. Only validated results advance the summary.
    /// Use `step_with_context` to supply coarse observations and receive the gate reason.
    pub fn step(
        &mut self,
        now: TimestampMs,
        snapshot: &ContextSnapshot,
        mind: &mut dyn LocalMind,
        brain: &mut dyn TopBrain,
    ) -> Result<Step, Error> {
        self.step_with_context(now, snapshot, mind, brain, CoarseContext::default(), false)
            .map(|(step, _)| step)
    }

    /// Evaluate coarse context before sending an eligible question to a cloud top brain.
    /// Supply current coarse observations and urgency from trusted caller policy.
    pub fn step_with_context(
        &mut self,
        now: TimestampMs,
        snapshot: &ContextSnapshot,
        mind: &mut dyn LocalMind,
        brain: &mut dyn TopBrain,
        context: CoarseContext,
        urgent: bool,
    ) -> Result<(Step, Option<WakeExplanation>), Error> {
        let evidence = Evidence::check(snapshot, now).inspect_err(|_| self.recovering.clear())?;
        if self.local_retry.blocked(now) {
            return Err(Error::Backoff);
        }
        let local = mind
            .perceive(LocalMindInput {
                snapshot,
                prior_summary: self.summary(),
                limits: self.limits,
            })
            .inspect_err(|error| {
                self.recovering.clear();
                // Pre-inference admission refusals do not move the retry deadline.
                if *error != Error::LimitExceeded {
                    self.local_retry.fail(now);
                }
            })?;
        evidence
            .check_output(&local, self.limits)
            .inspect_err(|_| {
                self.recovering.clear();
                self.local_retry.fail(now);
            })?;
        self.local_retry = Backoff::default();

        let mut explanation = None;
        let outcome = match &local.escalation {
            None => {
                self.observe_quiet(snapshot);
                Outcome::Quiet
            }
            Some(escalation) => {
                self.recovering.clear();
                let cited: Vec<_> = snapshot
                    .facts
                    .iter()
                    .filter(|fact| escalation.evidence_fact_ids.contains(&fact.id))
                    .collect();
                let values: BTreeSet<_> = cited.iter().map(|fact| fingerprint(fact)).collect();
                match self.last_escalation_ms {
                    Some(_) if same_episode(&self.active_evidence, &values) => Outcome::Quiet,
                    _ if self.brain_retry.blocked(now) => Outcome::Suppressed,
                    Some(at)
                        if now < at || Duration::from_millis(now.abs_diff(at)) < self.cooldown =>
                    {
                        Outcome::Suppressed
                    }
                    _ => {
                        let (decision, gate_explanation) =
                            context.escalation_check(urgent, escalation.confidence_milli);
                        explanation = gate_explanation;
                        if decision != CoarseDecision::AllowEscalation {
                            Outcome::Suppressed
                        } else {
                            let request = TopBrainRequest {
                                requested_at_ms: now,
                                escalation,
                                evidence: cited,
                                limits: self.limits,
                            };
                            let response = brain
                                .plan(request.clone())
                                .and_then(|response| {
                                    response.validate(&request, now)?;
                                    Ok(response)
                                })
                                .inspect_err(|_| self.brain_retry.fail(now))?;
                            self.brain_retry = Backoff::default();
                            self.last_escalation_ms = Some(now);
                            self.active_evidence = values;
                            Outcome::Escalated(response)
                        }
                    }
                }
            }
        };
        if matches!(outcome, Outcome::Suppressed) && explanation.is_none() {
            explanation = context
                .idle_fallback_reason()
                .map(|reason| WakeExplanation::new(reason, 0));
        }
        self.summary = Some(local.summary.clone());
        Ok((Step { local, outcome }, explanation))
    }
}

// In-process noise suppression only. Ignore sample IDs, ordering and timestamps.
// Never use this digest for identity, authorization or audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Fingerprint {
    stream: u64,
    value: u64,
    episode: EpisodeValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EpisodeValue {
    Exact(u64),
    Numeric,
    Gauge(u64),
}

fn fingerprint(fact: &Fact) -> Fingerprint {
    let mut hasher = DefaultHasher::new();
    (&fact.source, &fact.kind).hash(&mut hasher);
    let stream = hasher.finish();
    (std::mem::discriminant(&fact.availability), &fact.payload).hash(&mut hasher);
    // Numeric samples fluctuate even when the question remains active.
    let value = hasher.finish();
    let episode = if fact.availability != Availability::Observed {
        EpisodeValue::Exact(value)
    } else if fact.payload.is_number() {
        EpisodeValue::Numeric
    } else {
        fact.payload
            .as_object()
            .filter(|obj| obj.len() == 1)
            .and_then(|obj| obj.iter().next())
            .filter(|(_, value)| value.is_number())
            .map(|(key, _)| {
                let mut h = DefaultHasher::new();
                key.hash(&mut h);
                EpisodeValue::Gauge(h.finish())
            })
            .unwrap_or(EpisodeValue::Exact(value))
    };
    Fingerprint {
        episode,
        stream,
        value,
    }
}

fn same_episode(active: &BTreeSet<Fingerprint>, current: &BTreeSet<Fingerprint>) -> bool {
    let keys = |values: &BTreeSet<Fingerprint>| {
        values
            .iter()
            .map(|f| (f.stream, f.episode))
            .collect::<BTreeSet<_>>()
    };
    keys(active) == keys(current)
}
