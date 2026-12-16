//! Core domain types for CyberSpine.
//!
//! This crate intentionally has no Windows, UI, MCP, ACP, SQLite, or model
//! provider dependency. Facts, hypotheses, proposals, approvals, and action
//! results are separate types so they cannot be silently conflated by an
//! adapter or a user interface.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod plugin;
pub mod review;

pub type TimestampMs = i64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyLevel {
    Public,
    Internal,
    Sensitive,
    Restricted,
}

impl PrivacyLevel {
    pub fn may_enter_context(self, ceiling: PrivacyLevel) -> bool {
        self <= ceiling && self <= PrivacyLevel::Internal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    /// The sensor measured a value, including a measured absence.
    Observed,
    /// The sensor exists but could not produce a trustworthy value now.
    TemporarilyUnavailable,
    /// The sensor or capability is not available on this system/configuration.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    pub id: String,
    pub source: String,
    pub kind: String,
    pub observed_at_ms: TimestampMs,
    pub valid_until_ms: Option<TimestampMs>,
    pub privacy: PrivacyLevel,
    pub availability: Availability,
    pub dedupe_key: Option<String>,
    pub payload: Value,
}

impl Fact {
    pub fn validate(&self) -> Result<(), CoreError> {
        require_non_empty("fact.id", &self.id)?;
        require_non_empty("fact.source", &self.source)?;
        require_non_empty("fact.kind", &self.kind)?;
        if let Some(valid_until_ms) = self.valid_until_ms
            && valid_until_ms <= self.observed_at_ms
        {
            return Err(CoreError::InvalidTimeRange {
                field: "fact.valid_until_ms",
            });
        }
        Ok(())
    }

    pub fn is_expired_at(&self, now_ms: TimestampMs) -> bool {
        self.valid_until_ms
            .is_some_and(|valid_until_ms| now_ms >= valid_until_ms)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hypothesis {
    pub id: String,
    pub statement: String,
    pub evidence_fact_ids: Vec<String>,
    /// Confidence in thousandths, from 0 through 1000.
    pub confidence_milli: u16,
    pub uncertainty: String,
    pub created_at_ms: TimestampMs,
    pub valid_until_ms: Option<TimestampMs>,
}

impl Hypothesis {
    pub fn validate(&self) -> Result<(), CoreError> {
        require_non_empty("hypothesis.id", &self.id)?;
        require_non_empty("hypothesis.statement", &self.statement)?;
        require_non_empty("hypothesis.uncertainty", &self.uncertainty)?;
        if self.evidence_fact_ids.is_empty() {
            return Err(CoreError::MissingEvidence);
        }
        if self.confidence_milli > 1000 {
            return Err(CoreError::InvalidConfidence(self.confidence_milli));
        }
        if let Some(valid_until_ms) = self.valid_until_ms
            && valid_until_ms <= self.created_at_ms
        {
            return Err(CoreError::InvalidTimeRange {
                field: "hypothesis.valid_until_ms",
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub requested_by: String,
    pub action_kind: String,
    pub parameters: Value,
    pub risk: RiskLevel,
    pub created_at_ms: TimestampMs,
    pub expires_at_ms: TimestampMs,
}

impl Proposal {
    pub fn validate(&self) -> Result<(), CoreError> {
        require_non_empty("proposal.id", &self.id)?;
        require_non_empty("proposal.requested_by", &self.requested_by)?;
        require_non_empty("proposal.action_kind", &self.action_kind)?;
        if self.expires_at_ms <= self.created_at_ms {
            return Err(CoreError::InvalidTimeRange {
                field: "proposal.expires_at_ms",
            });
        }
        Ok(())
    }

    pub fn is_expired_at(&self, now_ms: TimestampMs) -> bool {
        now_ms >= self.expires_at_ms
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approved,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub proposal_id: String,
    /// SHA-256 hex digest of the canonical proposal parameters.
    pub parameter_digest: String,
    pub decided_by: String,
    pub decided_at_ms: TimestampMs,
    pub expires_at_ms: TimestampMs,
    pub decision: ApprovalDecision,
}

impl Approval {
    pub fn validate(&self) -> Result<(), CoreError> {
        require_non_empty("approval.proposal_id", &self.proposal_id)?;
        require_non_empty("approval.parameter_digest", &self.parameter_digest)?;
        require_non_empty("approval.decided_by", &self.decided_by)?;
        if self.expires_at_ms <= self.decided_at_ms {
            return Err(CoreError::InvalidTimeRange {
                field: "approval.expires_at_ms",
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    Succeeded,
    Failed,
    Rejected,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult {
    pub proposal_id: String,
    pub status: ActionStatus,
    pub started_at_ms: Option<TimestampMs>,
    pub finished_at_ms: TimestampMs,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextSnapshot {
    pub generated_at_ms: TimestampMs,
    pub valid_until_ms: TimestampMs,
    pub facts: Vec<Fact>,
    pub hypotheses: Vec<Hypothesis>,
    pub suppressed_fact_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    EmptyField { field: &'static str },
    InvalidTimeRange { field: &'static str },
    MissingEvidence,
    InvalidConfidence(u16),
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyField { field } => write!(formatter, "{field} must not be empty"),
            Self::InvalidTimeRange { field } => {
                write!(formatter, "{field} must be after its start time")
            }
            Self::MissingEvidence => write!(formatter, "hypothesis must cite evidence facts"),
            Self::InvalidConfidence(value) => {
                write!(formatter, "confidence_milli {value} is outside 0..=1000")
            }
        }
    }
}

impl std::error::Error for CoreError {}

fn require_non_empty(field: &'static str, value: &str) -> Result<(), CoreError> {
    if value.trim().is_empty() {
        Err(CoreError::EmptyField { field })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn restricted_facts_never_enter_context() {
        assert!(!PrivacyLevel::Sensitive.may_enter_context(PrivacyLevel::Restricted));
        assert!(!PrivacyLevel::Restricted.may_enter_context(PrivacyLevel::Restricted));
        assert!(PrivacyLevel::Internal.may_enter_context(PrivacyLevel::Sensitive));
        assert!(!PrivacyLevel::Sensitive.may_enter_context(PrivacyLevel::Internal));
    }

    #[test]
    fn hypothesis_requires_evidence_and_bounded_confidence() {
        let mut hypothesis = Hypothesis {
            id: "hyp-1".into(),
            statement: "The user may be researching".into(),
            evidence_fact_ids: vec![],
            confidence_milli: 700,
            uncertainty: "Only foreground-app facts are available".into(),
            created_at_ms: 10,
            valid_until_ms: Some(20),
        };
        assert_eq!(hypothesis.validate(), Err(CoreError::MissingEvidence));

        hypothesis.evidence_fact_ids.push("fact-1".into());
        hypothesis.confidence_milli = 1001;
        assert_eq!(
            hypothesis.validate(),
            Err(CoreError::InvalidConfidence(1001))
        );
    }

    #[test]
    fn fact_round_trips_through_json() {
        let fact = Fact {
            id: "fact-1".into(),
            source: "peripheral.window.foreground".into(),
            kind: "foreground_app".into(),
            observed_at_ms: 100,
            valid_until_ms: Some(200),
            privacy: PrivacyLevel::Internal,
            availability: Availability::Observed,
            dedupe_key: Some("code".into()),
            payload: json!({"app": "Code.exe"}),
        };
        let encoded = serde_json::to_string(&fact).unwrap();
        let decoded: Fact = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, fact);
        assert!(!decoded.is_expired_at(199));
        assert!(decoded.is_expired_at(200));
    }
}
