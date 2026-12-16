//! The UI can confirm only the ID of a resident-owned proposal.

use crate::{Connector, DismissalActionKind, ReadClient, Role, Token, VERSION, View};
use serde::{Deserialize, Serialize};

pub(super) const RECEIPTS_METHOD: &str = "recent_action_receipts";
pub(super) const JUDGEMENTS_METHOD: &str = "recent_judgements";
pub(super) const JUDGEMENT_HISTORY_METHOD: &str = "judgement_history";
pub(super) const MAX_APPROVAL_REPLY: usize = 1024;
pub(super) const MAX_JUDGEMENT_REPLY: usize = 4096;

#[cfg(any(windows, test))]
pub(super) mod focus;
mod judgement_text;
pub const MAX_JUDGEMENT_ROUNDS: usize = 5;
pub const JUDGEMENT_HISTORY_LIMIT: usize = 50;
pub(super) const MAX_JUDGEMENT_HISTORY_REPLY: usize = 40 * 1024;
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
    WinUiNotEnabled,
    RequesterUnverified,
    ScreenLocked,
    SessionChanged,
    DesktopChanged,
    WindowChanged,
    ContextUnverified,
}

impl ApprovalFailure {
    pub(super) fn context_tag(self) -> Option<&'static str> {
        Some(match self {
            Self::WinUiNotEnabled => "winui_not_enabled",
            Self::RequesterUnverified => "requester_unverified",
            Self::ScreenLocked => "screen_locked",
            Self::SessionChanged => "session_changed",
            Self::DesktopChanged => "desktop_changed",
            Self::WindowChanged => "window_changed",
            Self::ContextUnverified => "context_unverified",
            _ => return None,
        })
    }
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
    Ignored,
    TimedOut,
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
            Self::Ignored => "ignored",
            Self::TimedOut => "timed_out",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionReceipt {
    #[serde(with = "crate::review_feed::proposal_id")]
    pub proposal_id: u128,
    pub action_kind: DismissalActionKind,
    pub at_ms: i64,
    pub result: Result<(), ExecutionFailure>,
}

/// A bounded account of one admitted active foreground change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgementRound {
    #[serde(with = "crate::review_feed::proposal_id")]
    pub id: u128,
    pub at_ms: i64,
    pub local: LocalVerdict,
    /// Unknown while the round is in progress or was interrupted by a restart.
    pub top_called: Option<bool>,
    pub outcome: JudgementOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observations: Option<JudgementObservations>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<JudgementBlock>,
    /// The decision before cancellation or a failed confirmation step hid it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_outcome: Option<JudgementOutcome>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgementObservations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wifi_connected: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_battery: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgementBlock {
    QuietHours,
    Session,
    Approval,
    Cooldown,
    Context,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgementSummary {
    local: LocalVerdict,
    top_called: Option<bool>,
    outcome: JudgementOutcome,
}

impl From<&JudgementRound> for JudgementSummary {
    fn from(round: &JudgementRound) -> Self {
        Self {
            local: round.local,
            top_called: round.top_called,
            outcome: round.outcome,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalVerdict {
    Pending,
    NotRun,
    Failed,
    Quiet,
    Escalate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgementOutcome {
    Interrupted,
    ContextBlocked,
    NotConfigured,
    TimedOut,
    Offline,
    ProviderUnavailable,
    InvalidAdvice,
    Quiet,
    NoActionAdvised,
    ReviewAdvised,
    CardPending,
    CardUnavailable,
    Superseded,
}

pub trait ApprovalHandler: Send + Sync {
    fn approve(&self, proposal_id: u128) -> Result<ActionReceipt, ApprovalFailure>;
    fn approve_winui(
        &self,
        _proposal_id: u128,
        _check: &mut dyn FnMut() -> Result<(), ApprovalFailure>,
    ) -> Result<ActionReceipt, ApprovalFailure> {
        Err(ApprovalFailure::Unavailable)
    }
    fn recent_receipts(&self) -> Option<Vec<ActionReceipt>>;
    fn latest_judgement(&self) -> Option<JudgementSummary> {
        self.recent_judgements()?
            .first()
            .map(JudgementSummary::from)
    }

    fn recent_judgements(&self) -> Option<Vec<JudgementRound>> {
        None
    }

    fn judgement_history(&self) -> Option<Vec<JudgementRound>> {
        None
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ApprovalMethod {
    Approve,
    ApproveWinui,
}

#[derive(Clone, Copy)]
pub enum ApprovalClient {
    Legacy,
    WinUi { window: u64 },
}

pub type ApprovalCheck<'a> = Box<dyn FnMut() -> Result<(), ApprovalFailure> + 'a>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApprovalFrame {
    pub(super) version: u8,
    pub(super) token: Token,
    pub(super) method: ApprovalMethod,
    #[serde(with = "crate::review_feed::proposal_id")]
    pub(super) proposal_id: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) window: Option<u64>,
}

impl<C: Connector> ReadClient<C> {
    pub fn approve(&self, proposal_id: u128) -> Option<Result<ActionReceipt, ApprovalFailure>> {
        self.submit_approval(proposal_id, ApprovalMethod::Approve, None)
    }

    pub fn approve_winui(
        &self,
        proposal_id: u128,
        window: u64,
    ) -> Option<Result<ActionReceipt, ApprovalFailure>> {
        self.submit_approval(proposal_id, ApprovalMethod::ApproveWinui, Some(window))
    }

    fn submit_approval(
        &self,
        proposal_id: u128,
        method: ApprovalMethod,
        window: Option<u64>,
    ) -> Option<Result<ActionReceipt, ApprovalFailure>> {
        if self.role != Role::Ui {
            return None;
        }
        let frame = ApprovalFrame {
            version: VERSION,
            token: self.token,
            method,
            proposal_id,
            window,
        };
        match self
            .exchange(frame, self.timeout, MAX_APPROVAL_REPLY)
            .ok()?
        {
            View::ApprovalReply(reply) => Some(reply),
            _ => None,
        }
    }

    pub fn recent_judgements(&self) -> Option<Vec<JudgementRound>> {
        self.read_judgements(JUDGEMENTS_METHOD, MAX_JUDGEMENT_REPLY, MAX_JUDGEMENT_ROUNDS)
    }

    pub fn judgement_history(&self) -> Option<Vec<JudgementRound>> {
        self.read_judgements(
            JUDGEMENT_HISTORY_METHOD,
            MAX_JUDGEMENT_HISTORY_REPLY,
            JUDGEMENT_HISTORY_LIMIT,
        )
    }

    fn read_judgements(
        &self,
        method: &str,
        reply_limit: usize,
        round_limit: usize,
    ) -> Option<Vec<JudgementRound>> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(method, reply_limit)? {
            View::JudgementRounds(rounds) if rounds.len() <= round_limit => Some(rounds),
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
