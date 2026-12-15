use crate::{OpenError, Refusal};

const MINUTE_MS: i64 = 60_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActionKindCode {
    OpenWorkspace,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutcomeCode {
    /// The configured opener returned success.
    DispatchAccepted,
    Refused,
    DispatchFailed,
}

/// Add a code only when the executor can establish a specific reversal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UndoKindCode {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reversibility {
    Reversible(UndoKindCode),
    NotReversible,
    Unknown,
}

/// A fixed-size summary of a returned executor attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExecutionReceipt {
    action_kind: ActionKindCode,
    minute_bucket: i64,
    result: Result<(), Refusal>,
}

impl ExecutionReceipt {
    pub(crate) fn open_workspace(now_ms: i64, result: Result<(), Refusal>) -> Self {
        Self {
            action_kind: ActionKindCode::OpenWorkspace,
            minute_bucket: now_ms.div_euclid(MINUTE_MS),
            result,
        }
    }

    pub fn action_kind(&self) -> ActionKindCode {
        self.action_kind
    }

    /// The floor of the supplied attempt time in milliseconds divided by 60,000.
    pub fn minute_bucket(&self) -> i64 {
        self.minute_bucket
    }

    pub fn result(&self) -> Result<(), Refusal> {
        self.result
    }

    pub fn outcome(&self) -> OutcomeCode {
        match self.result {
            Ok(()) => OutcomeCode::DispatchAccepted,
            Err(Refusal::Opener(OpenError::DispatchFailed)) => OutcomeCode::DispatchFailed,
            Err(
                Refusal::WrongTarget
                | Refusal::Authorization
                | Refusal::InvalidDirectory
                | Refusal::OutsideRoots
                | Refusal::Opener(_),
            ) => OutcomeCode::Refused,
        }
    }

    pub fn reversibility(&self) -> Reversibility {
        match self.outcome() {
            OutcomeCode::DispatchAccepted | OutcomeCode::Refused => Reversibility::NotReversible,
            OutcomeCode::DispatchFailed => Reversibility::Unknown,
        }
    }

    pub fn reversible(&self) -> bool {
        matches!(self.reversibility(), Reversibility::Reversible(_))
    }

    /// A single display line built entirely from fixed text and coarse receipt codes.
    /// Acceptance means that the opener accepted the request.
    pub fn outcome_line(&self) -> &'static str {
        use ActionKindCode::OpenWorkspace;

        #[allow(
            unreachable_patterns,
            reason = "future receipt codes need an honest fallback"
        )]
        match (self.action_kind, self.result) {
            (OpenWorkspace, Ok(())) => "已发出打开工作区的请求。",
            (OpenWorkspace, Err(Refusal::Authorization)) => "未打开工作区，确认未通过或已失效。",
            (OpenWorkspace, Err(Refusal::WrongTarget)) => "未打开工作区，目标不匹配。",
            (OpenWorkspace, Err(Refusal::InvalidDirectory)) => "未打开工作区，目录不可用。",
            (OpenWorkspace, Err(Refusal::OutsideRoots)) => "未打开工作区，目录超出允许范围。",
            (OpenWorkspace, Err(Refusal::Opener(OpenError::IdentityUnverified))) => {
                "未打开工作区，打开前的身份验证未通过。"
            }
            (OpenWorkspace, Err(Refusal::Opener(OpenError::DispatchFailed))) => {
                "打开工作区失败，打开请求返回了错误。"
            }
            (OpenWorkspace, Err(Refusal::Opener(OpenError::IdentityChanged))) => {
                "未打开工作区，目录身份已变化。"
            }
            (OpenWorkspace, Err(Refusal::Opener(OpenError::DirectoryMissing))) => {
                "未打开工作区，目录已不存在。"
            }
            (OpenWorkspace, Err(Refusal::Opener(OpenError::PlatformUnavailable))) => {
                "当前平台无法打开工作区。"
            }
            (OpenWorkspace, Err(Refusal::Opener(OpenError::ApprovalExpired))) => {
                "未打开工作区，批准已过期。"
            }
            (OpenWorkspace, Err(Refusal::Opener(OpenError::ApprovalContextChanged))) => {
                "未打开工作区，打开前的批准核验未通过。"
            }
            _ => "操作结果未知。",
        }
    }
}

/// Proposal input for a future supported undo. The resident must bind the
/// exact target and obtain fresh approval through its ordinary proposal flow.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UndoIntent {
    kind: UndoKindCode,
}

impl UndoIntent {
    pub fn from_receipt(receipt: &ExecutionReceipt) -> Option<Self> {
        match (receipt.outcome(), receipt.reversibility()) {
            (OutcomeCode::DispatchAccepted, Reversibility::Reversible(kind)) => Some(Self { kind }),
            _ => None,
        }
    }

    pub fn kind(&self) -> UndoKindCode {
        self.kind
    }
}
