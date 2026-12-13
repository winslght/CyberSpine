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
    outcome: OutcomeCode,
    reversibility: Reversibility,
}

impl ExecutionReceipt {
    pub(crate) fn open_workspace(now_ms: i64, outcome: Result<(), Refusal>) -> Self {
        let (outcome, reversibility) = match outcome {
            Ok(()) => (OutcomeCode::DispatchAccepted, Reversibility::NotReversible),
            Err(Refusal::Opener(OpenError::DispatchFailed)) => {
                (OutcomeCode::DispatchFailed, Reversibility::Unknown)
            }
            Err(
                Refusal::WrongTarget
                | Refusal::Authorization
                | Refusal::InvalidDirectory
                | Refusal::OutsideRoots
                | Refusal::Opener(OpenError::IdentityUnverified),
            ) => (OutcomeCode::Refused, Reversibility::NotReversible),
        };
        Self {
            action_kind: ActionKindCode::OpenWorkspace,
            minute_bucket: now_ms.div_euclid(MINUTE_MS),
            outcome,
            reversibility,
        }
    }

    pub fn action_kind(&self) -> ActionKindCode {
        self.action_kind
    }

    /// The floor of the supplied attempt time in milliseconds divided by 60,000.
    pub fn minute_bucket(&self) -> i64 {
        self.minute_bucket
    }

    pub fn outcome(&self) -> OutcomeCode {
        self.outcome
    }

    pub fn reversibility(&self) -> Reversibility {
        self.reversibility
    }

    pub fn reversible(&self) -> bool {
        matches!(self.reversibility, Reversibility::Reversible(_))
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
        match (receipt.outcome, receipt.reversibility) {
            (OutcomeCode::DispatchAccepted, Reversibility::Reversible(kind)) => Some(Self { kind }),
            _ => None,
        }
    }

    pub fn kind(&self) -> UndoKindCode {
        self.kind
    }
}
