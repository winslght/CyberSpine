//! The UI can confirm only the ID of a resident-owned proposal.

use crate::{Connector, DismissalActionKind, ReadClient, Role, Token, VERSION, View};
use serde::{Deserialize, Serialize};

pub(super) const RECEIPTS_METHOD: &str = "recent_action_receipts";
pub(super) const MAX_APPROVAL_REPLY: usize = 1024;
pub const MAX_ACTION_RECEIPTS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalFailure {
    UnknownProposal,
    ExpiredProposal,
    ClosedProposal,
    Blocked,
    Unavailable,
    ReceiptUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionFailure {
    DirectoryMissing,
    IdentityChanged,
    DirectoryUnavailable,
    AuthorizationFailed,
    ApprovalExpired,
    OpenFailed,
    PlatformUnavailable,
}

impl ExecutionFailure {
    pub fn tag(self) -> &'static str {
        match self {
            Self::DirectoryMissing => "directory_missing",
            Self::IdentityChanged => "identity_changed",
            Self::DirectoryUnavailable => "directory_unavailable",
            Self::AuthorizationFailed => "authorization_failed",
            Self::ApprovalExpired => "approval_expired",
            Self::OpenFailed => "open_failed",
            Self::PlatformUnavailable => "platform_unavailable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionReceipt {
    pub action_kind: DismissalActionKind,
    pub at_ms: i64,
    pub result: Result<(), ExecutionFailure>,
}

pub trait ApprovalHandler: Send + Sync {
    fn approve(&self, proposal_id: u128) -> Result<ActionReceipt, ApprovalFailure>;
    fn recent_receipts(&self) -> Option<Vec<ActionReceipt>>;
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ApprovalMethod {
    Approve,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApprovalFrame {
    pub(super) version: u8,
    pub(super) token: Token,
    method: ApprovalMethod,
    #[serde(with = "crate::review_feed::proposal_id")]
    pub(super) proposal_id: u128,
}

impl<C: Connector> ReadClient<C> {
    pub fn approve(&self, proposal_id: u128) -> Option<Result<ActionReceipt, ApprovalFailure>> {
        if self.role != Role::Ui {
            return None;
        }
        let frame = ApprovalFrame {
            version: VERSION,
            token: self.token,
            method: ApprovalMethod::Approve,
            proposal_id,
        };
        match self
            .exchange(frame, self.timeout, MAX_APPROVAL_REPLY)
            .ok()?
        {
            View::ApprovalReply(reply) => Some(reply),
            _ => None,
        }
    }

    pub fn recent_action_receipts(&self) -> Option<Vec<ActionReceipt>> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(RECEIPTS_METHOD, MAX_APPROVAL_REPLY)? {
            View::ActionReceipts(receipts) if receipts.len() <= MAX_ACTION_RECEIPTS => {
                Some(receipts)
            }
            _ => None,
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
