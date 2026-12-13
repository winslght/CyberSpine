//! Permission policy and approval binding.
//!
//! MCP/ACP permission prompts are only communication channels. This crate is
//! the enforcement point CyberSpine checks immediately before it executes a
//! local action.

pub mod sensor_permissions;
pub mod settings;

use cyberspine_core::{Approval, ApprovalDecision, Proposal, RiskLevel, TimestampMs};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const ACTION_OPEN_WORKSPACE: &str = "open_workspace";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub allowed_action_kinds: BTreeSet<String>,
    pub approved_workspaces: BTreeSet<String>,
    pub maximum_risk: RiskLevel,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            allowed_action_kinds: BTreeSet::from([ACTION_OPEN_WORKSPACE.to_owned()]),
            approved_workspaces: BTreeSet::new(),
            maximum_risk: RiskLevel::Low,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyDecision {
    RequiresConfirmation,
    Denied { reason: String },
}

impl Policy {
    pub fn evaluate_proposal(&self, proposal: &Proposal, now_ms: TimestampMs) -> PolicyDecision {
        if let Err(error) = proposal.validate() {
            return denied(error.to_string());
        }
        if proposal.is_expired_at(now_ms) {
            return denied("proposal has expired");
        }
        if !self.allowed_action_kinds.contains(&proposal.action_kind) {
            return denied("action kind is not allowed in this phase");
        }
        if proposal.risk > self.maximum_risk {
            return denied("action risk exceeds the configured maximum");
        }
        if proposal.action_kind == ACTION_OPEN_WORKSPACE {
            let Some(workspace) = proposal
                .parameters
                .get("workspace")
                .and_then(|value| value.as_str())
            else {
                return denied("open_workspace requires a workspace parameter");
            };
            if !self.approved_workspaces.contains(workspace) {
                return denied("workspace is not in the user-approved list");
            }
        }
        PolicyDecision::RequiresConfirmation
    }

    pub fn verify_approval(
        &self,
        proposal: &Proposal,
        approval: &Approval,
        now_ms: TimestampMs,
    ) -> Result<(), PolicyError> {
        if let PolicyDecision::Denied { reason } = self.evaluate_proposal(proposal, now_ms) {
            return Err(PolicyError::Denied(reason));
        }
        approval
            .validate()
            .map_err(|error| PolicyError::Denied(error.to_string()))?;
        if approval.proposal_id != proposal.id {
            return Err(PolicyError::ApprovalMismatch);
        }
        if approval.decision != ApprovalDecision::Approved {
            return Err(PolicyError::NotApproved);
        }
        if now_ms >= approval.expires_at_ms {
            return Err(PolicyError::ApprovalExpired);
        }
        if approval.parameter_digest != proposal_digest(proposal) {
            return Err(PolicyError::ParameterDigestMismatch);
        }
        Ok(())
    }
}

fn denied(reason: impl Into<String>) -> PolicyDecision {
    PolicyDecision::Denied {
        reason: reason.into(),
    }
}

/// Digest bound to the exact requester, action kind, and canonical parameters.
/// Changing any parameter after confirmation invalidates the approval.
pub fn proposal_digest(proposal: &Proposal) -> String {
    let canonical = serde_json::json!({
        "action_kind": proposal.action_kind,
        "parameters": proposal.parameters,
        "requested_by": proposal.requested_by,
    });
    let bytes = serde_json::to_vec(&canonical).expect("JSON value serialization cannot fail");
    hex_digest(&bytes)
}

pub fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut output, "{byte:02x}").expect("writing to String cannot fail");
    }
    output
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSuppression {
    pub scope: String,
    pub reason: String,
    pub created_at_ms: TimestampMs,
    pub expires_at_ms: TimestampMs,
}

impl ScopedSuppression {
    pub fn is_active_at(&self, scope: &str, now_ms: TimestampMs) -> bool {
        self.scope == scope && now_ms < self.expires_at_ms
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyError {
    Denied(String),
    ApprovalMismatch,
    NotApproved,
    ApprovalExpired,
    ParameterDigestMismatch,
}

impl std::fmt::Display for PolicyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(reason) => write!(formatter, "policy denied action: {reason}"),
            Self::ApprovalMismatch => write!(formatter, "approval belongs to another proposal"),
            Self::NotApproved => write!(formatter, "proposal was not approved"),
            Self::ApprovalExpired => write!(formatter, "approval has expired"),
            Self::ParameterDigestMismatch => {
                write!(formatter, "proposal parameters changed after approval")
            }
        }
    }
}

impl std::error::Error for PolicyError {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn proposal() -> Proposal {
        Proposal {
            id: "proposal-1".into(),
            requested_by: "codex".into(),
            action_kind: ACTION_OPEN_WORKSPACE.into(),
            parameters: json!({"workspace": "C:/work/CyberSpine", "with": "explorer"}),
            risk: RiskLevel::Low,
            created_at_ms: 100,
            expires_at_ms: 1_000,
        }
    }

    fn policy() -> Policy {
        Policy {
            approved_workspaces: BTreeSet::from(["C:/work/CyberSpine".to_owned()]),
            ..Policy::default()
        }
    }

    #[test]
    fn approved_workspace_still_requires_confirmation() {
        assert_eq!(
            policy().evaluate_proposal(&proposal(), 200),
            PolicyDecision::RequiresConfirmation
        );
    }

    #[test]
    fn unapproved_workspace_is_denied() {
        let mut proposal = proposal();
        proposal.parameters = json!({"workspace": "C:/private"});
        assert!(matches!(
            policy().evaluate_proposal(&proposal, 200),
            PolicyDecision::Denied { .. }
        ));
    }

    #[test]
    fn parameter_tampering_invalidates_approval() {
        let proposal = proposal();
        let approval = Approval {
            proposal_id: proposal.id.clone(),
            parameter_digest: proposal_digest(&proposal),
            decided_by: "user".into(),
            decided_at_ms: 200,
            expires_at_ms: 900,
            decision: ApprovalDecision::Approved,
        };
        assert_eq!(policy().verify_approval(&proposal, &approval, 300), Ok(()));

        let mut tampered = proposal.clone();
        tampered.parameters = json!({"workspace": "C:/work/CyberSpine", "with": "powershell"});
        assert_eq!(
            policy().verify_approval(&tampered, &approval, 300),
            Err(PolicyError::ParameterDigestMismatch)
        );
    }

    #[test]
    fn suppression_is_scoped_and_expires() {
        let suppression = ScopedSuppression {
            scope: "proposal:open_workspace:C:/work/CyberSpine".into(),
            reason: "user rejected".into(),
            created_at_ms: 100,
            expires_at_ms: 200,
        };
        assert!(suppression.is_active_at("proposal:open_workspace:C:/work/CyberSpine", 199));
        assert!(!suppression.is_active_at("proposal:open_workspace:other", 199));
        assert!(!suppression.is_active_at("proposal:open_workspace:C:/work/CyberSpine", 200));
    }
}
