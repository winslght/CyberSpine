//! Trusted resident-side dispatch of confirmed workspace actions.
#![deny(unsafe_code)]

use cyberspine_actions::{ActionProposal, Approval, ApprovalBook, OpenWorkspace};
use cyberspine_journal::episode::{
    EpisodeId, EpisodeJournal, LimbOutcome, MinuteBucket, WriteError,
};
use cyberspine_policy::{ACTION_OPEN_WORKSPACE, Policy, hex_digest};
use std::path::{Path, PathBuf};

mod receipt;
pub use receipt::{
    ActionKindCode, ExecutionReceipt, OutcomeCode, Reversibility, UndoIntent, UndoKindCode,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenError {
    IdentityUnverified,
    IdentityChanged,
    DirectoryMissing,
    PlatformUnavailable,
    ApprovalExpired,
    ApprovalContextChanged,
    DispatchFailed,
}

pub trait Opener {
    fn open(&mut self, directory: &Path) -> Result<(), OpenError>;
}

impl Opener for Box<dyn Opener + Send> {
    fn open(&mut self, directory: &Path) -> Result<(), OpenError> {
        self.as_mut().open(directory)
    }
}

/// Dispatches a verified workspace directory to the Windows shell.
pub struct WindowsOpener;

#[cfg(windows)]
mod windows;

impl Opener for WindowsOpener {
    #[cfg(windows)]
    fn open(&mut self, target: &Path) -> Result<(), OpenError> {
        windows::open(target, &verified_directory(target)?)
    }

    #[cfg(not(windows))]
    fn open(&mut self, _: &Path) -> Result<(), OpenError> {
        Err(OpenError::PlatformUnavailable)
    }
}

#[cfg(any(windows, test))]
fn verified_directory(target: &Path) -> Result<PathBuf, OpenError> {
    directory(target).map_err(|_| OpenError::IdentityUnverified)
}

#[cfg(any(windows, test))]
fn shell_dispatch_result(result: isize) -> Result<(), OpenError> {
    if result > 32 {
        Ok(())
    } else {
        Err(OpenError::DispatchFailed)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    WrongTarget,
    Authorization,
    InvalidDirectory,
    OutsideRoots,
    Opener(OpenError),
}

/// The resident supplies a live episode associated with the proposal and trusted time.
pub struct EpisodeAttempt<'a> {
    pub journal: &'a mut EpisodeJournal,
    pub id: EpisodeId,
    pub now_ms: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpisodeExecutionError {
    /// The episode journal requires a Unix time at or after the epoch.
    InvalidTime,
    /// The action attempt already returned. Preserve its result if write-back fails.
    Journal {
        error: WriteError,
        outcome: Result<(), Refusal>,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub struct AuditRecord {
    pub action_kind: &'static str,
    pub outcome: Result<(), Refusal>,
    pub target_digest: String,
}

/// One trusted registration per workspace/opener pair. Build before confirmation.
pub struct Executor<O> {
    pair: OpenWorkspace,
    target: PathBuf,
    resolved: PathBuf,
    roots: Vec<PathBuf>,
    opener: O,
    audit: Vec<AuditRecord>,
}

fn directory(path: &Path) -> Result<PathBuf, Refusal> {
    if !path.is_absolute() {
        return Err(Refusal::InvalidDirectory);
    }
    path.canonicalize()
        .ok()
        .filter(|p| p.is_dir())
        .ok_or(Refusal::InvalidDirectory)
}

impl<O: Opener> Executor<O> {
    pub fn register(
        pair: OpenWorkspace,
        target: &Path,
        roots: &[PathBuf],
        opener: O,
    ) -> Result<Self, Refusal> {
        Ok(Self {
            pair,
            target: target.to_owned(),
            resolved: directory(target)?,
            roots: roots
                .iter()
                .map(|p| directory(p))
                .collect::<Result<_, _>>()?,
            opener,
            audit: Vec::new(),
        })
    }

    pub fn drain_audit(&mut self) -> Vec<AuditRecord> {
        std::mem::take(&mut self.audit)
    }

    /// Run one confirmed attempt and record its own receipt against the resident's episode.
    /// `Completed` means the trusted opener accepted this dispatch. A journal error
    /// occurs after the attempt and carries its outcome for the caller's audit handling.
    /// Retrying journal write-back must never redispatch the action.
    pub fn execute_for_episode(
        &mut self,
        book: &mut ApprovalBook,
        approval: Approval,
        candidate: &ActionProposal,
        policy: &Policy,
        attempt: EpisodeAttempt<'_>,
    ) -> Result<Result<(), Refusal>, EpisodeExecutionError> {
        let unix_ms =
            u64::try_from(attempt.now_ms).map_err(|_| EpisodeExecutionError::InvalidTime)?;
        let (outcome, receipt) =
            self.execute_with_receipt(book, approval, candidate, policy, attempt.now_ms);
        // The receipt is constructed here from this open_workspace attempt. The
        // caller never supplies an outcome or receipt to attach to the episode.
        let limb_outcome = match receipt.outcome() {
            OutcomeCode::DispatchAccepted => LimbOutcome::Completed,
            OutcomeCode::DispatchFailed => LimbOutcome::Failed,
            OutcomeCode::Refused => LimbOutcome::NotRun,
        };
        attempt
            .journal
            .record_limb_receipt(
                attempt.id,
                MinuteBucket::from_unix_ms(unix_ms),
                limb_outcome,
            )
            .map_err(|error| EpisodeExecutionError::Journal { error, outcome })?;
        Ok(outcome)
    }

    /// Dispatch through the confirmed path and summarize the result of that attempt.
    pub fn execute_with_receipt(
        &mut self,
        book: &mut ApprovalBook,
        approval: Approval,
        candidate: &ActionProposal,
        policy: &Policy,
        now_ms: i64,
    ) -> (Result<(), Refusal>, ExecutionReceipt) {
        let receipt = self.execute_checked(book, approval, candidate, policy, now_ms, || Ok(()));
        (receipt.result(), receipt)
    }

    /// Pass the exact displayed snapshot and current trusted time and policy.
    pub fn execute(
        &mut self,
        book: &mut ApprovalBook,
        approval: Approval,
        candidate: &ActionProposal,
        policy: &Policy,
        now_ms: i64,
    ) -> Result<(), Refusal> {
        self.execute_checked(book, approval, candidate, policy, now_ms, || Ok(()))
            .result()
    }

    /// Check the registered directory identity at the point of dispatch, after the
    /// approval has been consumed and the executor's path confinement checks passed.
    pub fn execute_checked(
        &mut self,
        book: &mut ApprovalBook,
        approval: Approval,
        candidate: &ActionProposal,
        policy: &Policy,
        now_ms: i64,
        pre_dispatch: impl FnOnce() -> Result<(), OpenError>,
    ) -> ExecutionReceipt {
        let pair = &candidate.action;
        // Match the v1 ledger scope encoding, including on a mismatch.
        let target_digest = hex_digest(
            format!(
                "workspace/v1\0{}\0{}",
                pair.workspace_id.as_str(),
                pair.opener_id.as_str()
            )
            .as_bytes(),
        );
        let outcome = if pair != &self.pair {
            Err(Refusal::WrongTarget)
        } else {
            book.consume(&approval, candidate, policy, now_ms)
                .map_err(|_| Refusal::Authorization)
                .and_then(|()| self.open_confined(pre_dispatch))
        };
        self.audit.push(AuditRecord {
            action_kind: ACTION_OPEN_WORKSPACE,
            outcome,
            target_digest,
        });
        ExecutionReceipt::open_workspace(now_ms, outcome)
    }

    fn open_confined(
        &mut self,
        pre_dispatch: impl FnOnce() -> Result<(), OpenError>,
    ) -> Result<(), Refusal> {
        let current = directory(&self.target)?;
        if !self.roots.iter().any(|root| current.starts_with(root)) {
            return Err(Refusal::OutsideRoots);
        }
        if current != self.resolved {
            return Err(Refusal::WrongTarget);
        }
        pre_dispatch().map_err(Refusal::Opener)?;
        self.opener.open(&current).map_err(Refusal::Opener)
    }
}

#[cfg(test)]
mod tests;
