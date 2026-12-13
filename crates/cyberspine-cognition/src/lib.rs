//! Advisory cognition only. There is no dispatch, permission grant or executor.
mod history;
pub use history::{HistoricalEvidence, HistoricalMind, reflect};
mod cognition_loop;
pub use cognition_loop::{CognitionLoop, Outcome, Step};
pub mod wake_gate;

use cyberspine_core::{Availability, ContextSnapshot, Fact, Hypothesis, PrivacyLevel, TimestampMs};
use std::collections::BTreeSet;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidSnapshot,
    Privacy,
    InvalidEvidence,
    InvalidOutput,
    LimitExceeded,
    InvalidTask,
    DirectExecution,
    ProviderUnavailable,
    Backoff,
    ExpiredPlan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub summary_bytes: usize,
    pub max_hypotheses: usize,
    pub max_tasks: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            summary_bytes: 1024,
            max_hypotheses: 4,
            max_tasks: 3,
        }
    }
}

pub struct LocalMindInput<'a> {
    pub snapshot: &'a ContextSnapshot,
    pub prior_summary: Option<&'a str>,
    pub limits: Limits,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Escalation {
    pub question: String,
    pub evidence_fact_ids: Vec<String>,
    pub confidence_milli: u16,
}

/// Untrusted provider intent. Only NoActionAuthority is accepted, at either boundary.
/// Adapters must reject unknown commands and map tool calls to DirectExecution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    NoActionAuthority,
    DirectExecution,
}

impl Intent {
    fn validate(self) -> Result<(), Error> {
        match self {
            Self::NoActionAuthority => Ok(()),
            Self::DirectExecution => Err(Error::DirectExecution),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalMindOutput {
    pub summary: String,
    pub hypotheses: Vec<Hypothesis>,
    pub escalation: Option<Escalation>,
    pub intent: Intent,
}

pub trait LocalMind {
    fn perceive(&mut self, input: LocalMindInput<'_>) -> Result<LocalMindOutput, Error>;
}

pub const PLAN_WINDOW_MS: TimestampMs = 300_000;

#[derive(Clone)]
pub struct TopBrainRequest<'a> {
    pub requested_at_ms: TimestampMs,
    pub escalation: &'a Escalation,
    pub evidence: Vec<&'a Fact>,
    pub limits: Limits,
}

pub trait TopBrain {
    fn plan(&mut self, request: TopBrainRequest<'_>) -> Result<TopBrainResponse, Error>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub availability: Availability,
    pub evidence_fact_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advice {
    ReviewEvidence,
    AskUser,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recommendation {
    pub action: Advice,
    pub evidence_fact_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopBrainResponse {
    pub expires_at_ms: TimestampMs,
    pub claims: Vec<Claim>,
    pub recommendations: Vec<Recommendation>,
    pub plan: String,
    pub proposals: Vec<LimbTask>,
    pub intent: Intent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    WorkspaceSearch,
    FileReader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    ReadScopedFiles,
}

/// Requested bounds only. A scope names a resident-managed workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimbTask {
    pub objective: String,
    pub scope_id: String,
    pub allowed_tools: Vec<Tool>,
    pub permissions: Vec<Permission>,
    pub timeout: Duration,
    pub cancellation_id: String,
    pub intent: Intent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimbProgress {
    Pending,
    Running { update: String },
    CancellationRequested,
    Finished(LimbResult),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimbResult {
    Completed { summary: String },
    Failed,
    Cancelled,
    TimedOut,
}

impl LimbTask {
    pub const MAX_TIMEOUT: Duration = Duration::from_secs(300);

    pub fn validate(&self) -> Result<(), Error> {
        self.intent.validate()?;
        if self.objective.trim().is_empty()
            || self.scope_id.trim().is_empty()
            || self.cancellation_id.trim().is_empty()
            || self.timeout.is_zero()
            || self.timeout > Self::MAX_TIMEOUT
        {
            return Err(Error::InvalidTask);
        }
        Ok(())
    }
}

impl TopBrainResponse {
    pub fn validate(&self, request: &TopBrainRequest<'_>, now: TimestampMs) -> Result<(), Error> {
        if now < request.requested_at_ms
            || now >= self.expires_at_ms
            || self.expires_at_ms > request.requested_at_ms.saturating_add(PLAN_WINDOW_MS)
        {
            return Err(Error::ExpiredPlan);
        }
        let check = |ids: &[String], availability: Option<Availability>| {
            let mut seen = BTreeSet::new();
            if ids.is_empty()
                || ids.iter().any(|id| {
                    !seen.insert(id)
                        || !request.evidence.iter().any(|f| {
                            &f.id == id && availability.is_none_or(|a| a == f.availability)
                        })
                })
            {
                return Err(Error::InvalidEvidence);
            }
            Ok(())
        };
        if !(1..=4).contains(&self.claims.len()) {
            return Err(Error::InvalidEvidence);
        }
        for claim in &self.claims {
            check(&claim.evidence_fact_ids, Some(claim.availability))?;
        }
        for item in &self.recommendations {
            check(&item.evidence_fact_ids, None)?;
        }
        self.intent.validate()?;
        if self.plan.trim().is_empty() {
            return Err(Error::InvalidOutput);
        }
        if self.proposals.len() + self.recommendations.len() > request.limits.max_tasks {
            return Err(Error::LimitExceeded);
        }
        let mut ids = BTreeSet::new();
        for task in &self.proposals {
            task.validate()?;
            if !ids.insert(&task.cancellation_id) {
                return Err(Error::InvalidTask);
            }
        }
        Ok(())
    }
}

// A snapshot is publicly constructible. Recheck admission before any provider sees it.
struct Evidence<'a> {
    ids: BTreeSet<&'a str>,
    now: TimestampMs,
}

impl<'a> Evidence<'a> {
    fn check(snapshot: &'a ContextSnapshot, now: TimestampMs) -> Result<Self, Error> {
        if now < snapshot.generated_at_ms || now >= snapshot.valid_until_ms {
            return Err(Error::InvalidSnapshot);
        }
        let mut ids = BTreeSet::new();
        for fact in &snapshot.facts {
            if !fact.privacy.may_enter_context(PrivacyLevel::Internal) {
                return Err(Error::Privacy);
            }
            if fact.validate().is_err()
                || fact.is_expired_at(now)
                || fact.observed_at_ms > snapshot.generated_at_ms
                || !ids.insert(fact.id.as_str())
            {
                return Err(Error::InvalidSnapshot);
            }
        }
        let evidence = Self { ids, now };
        evidence.check_hypotheses(&snapshot.hypotheses)?;
        Ok(evidence)
    }

    fn check_ids(&self, ids: &[String]) -> Result<(), Error> {
        if ids.is_empty() || ids.iter().any(|id| !self.ids.contains(id.as_str())) {
            return Err(Error::InvalidEvidence);
        }
        Ok(())
    }

    fn check_hypotheses(&self, hypotheses: &[Hypothesis]) -> Result<(), Error> {
        for h in hypotheses {
            self.check_ids(&h.evidence_fact_ids)?;
            if h.validate().is_err()
                || h.created_at_ms > self.now
                || h.valid_until_ms.is_some_and(|end| self.now >= end)
            {
                return Err(Error::InvalidOutput);
            }
        }
        Ok(())
    }

    fn check_output(&self, output: &LocalMindOutput, limits: Limits) -> Result<(), Error> {
        output.intent.validate()?;
        if output.summary.len() > limits.summary_bytes
            || output.hypotheses.len() > limits.max_hypotheses
        {
            return Err(Error::LimitExceeded);
        }
        if output.summary.trim().is_empty() {
            return Err(Error::InvalidOutput);
        }
        self.check_hypotheses(&output.hypotheses)?;
        if let Some(e) = &output.escalation {
            self.check_ids(&e.evidence_fact_ids)?;
            if e.question.trim().is_empty() || e.confidence_milli > 1000 {
                return Err(Error::InvalidOutput);
            }
        }
        Ok(())
    }
}
