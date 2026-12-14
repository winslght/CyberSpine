use crate::{Connector, ReadClient, Role, Token, VERSION, View};
use cyberspine_core::TimestampMs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DismissalActionKind {
    OpenWorkspace,
}

impl DismissalActionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenWorkspace => "open_workspace",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DismissalRequest {
    pub proposal_id: u128,
    pub action_kind: DismissalActionKind,
    /// Caller-supplied Unix time in milliseconds.
    pub timestamp_ms: TimestampMs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DismissalRejectReason {
    Denied,
    Unavailable,
}

/// Resident rejection codes carried on the wire. The status window projects
/// card-specific failures to its existing Denied state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DismissalFailure {
    Denied,
    Unavailable,
    UnknownProposal,
    ExpiredProposal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DismissalReply {
    Ack,
    Rejected(DismissalRejectReason),
}

/// Handles an authenticated UI dismissal. The resident owns proposal validation
/// and cooldown recording. An acknowledged retry must leave the record unchanged.
pub trait DismissalHandler: Send + Sync {
    fn dismiss(&self, request: DismissalRequest) -> Result<(), DismissalFailure>;

    fn reject(&self, _request: DismissalRequest) -> Result<(), DismissalFailure> {
        Err(DismissalFailure::Denied)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DismissalMethod {
    Dismiss,
    Reject,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DismissalFrame {
    pub(super) version: u8,
    pub(super) token: Token,
    pub(super) method: DismissalMethod,
    proposal_id: String,
    action_kind: DismissalActionKind,
    timestamp_ms: TimestampMs,
}

impl DismissalFrame {
    pub(super) fn into_request(self) -> Option<DismissalRequest> {
        Some(DismissalRequest {
            proposal_id: parse_proposal_id(&self.proposal_id)?,
            action_kind: self.action_kind,
            timestamp_ms: self.timestamp_ms,
        })
    }
}

pub(super) fn parse_proposal_id(id: &str) -> Option<u128> {
    // A review ID is a u128. Canonical decimal text preserves every bit.
    let bytes = id.as_bytes();
    if !(1..=39).contains(&bytes.len())
        || (bytes.len() > 1 && bytes[0] == b'0')
        || !bytes.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    id.parse().ok()
}

impl<C: Connector> ReadClient<C> {
    /// Sends one confirmed dismissal over the UI endpoint. `None` means no
    /// valid reply was received or this client does not have the UI role.
    pub fn dismiss(&self, request: DismissalRequest) -> Option<DismissalReply> {
        self.decline(request, DismissalMethod::Dismiss)
    }

    pub fn reject_review(&self, request: DismissalRequest) -> Option<DismissalReply> {
        self.decline(request, DismissalMethod::Reject)
    }

    fn decline(
        &self,
        request: DismissalRequest,
        method: DismissalMethod,
    ) -> Option<DismissalReply> {
        Some(match self.decline_detailed(request, method)? {
            Ok(()) => DismissalReply::Ack,
            Err(DismissalFailure::Unavailable) => {
                DismissalReply::Rejected(DismissalRejectReason::Unavailable)
            }
            Err(
                DismissalFailure::Denied
                | DismissalFailure::UnknownProposal
                | DismissalFailure::ExpiredProposal,
            ) => DismissalReply::Rejected(DismissalRejectReason::Denied),
        })
    }

    /// Sends a dismissal and returns the resident's specific rejection reason.
    pub fn dismiss_detailed(
        &self,
        request: DismissalRequest,
    ) -> Option<Result<(), DismissalFailure>> {
        self.decline_detailed(request, DismissalMethod::Dismiss)
    }

    fn decline_detailed(
        &self,
        request: DismissalRequest,
        method: DismissalMethod,
    ) -> Option<Result<(), DismissalFailure>> {
        if self.role != Role::Ui {
            return None;
        }
        let frame = DismissalFrame {
            version: VERSION,
            token: self.token,
            method,
            proposal_id: request.proposal_id.to_string(),
            action_kind: request.action_kind,
            timestamp_ms: request.timestamp_ms,
        };
        match self.request_with(frame, self.timeout).ok()? {
            View::DismissalAck => Some(Ok(())),
            View::DismissalRejected(reason) => Some(Err(reason)),
            _ => None,
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
