//! Trusted resident-side simulation. No process launch or transport.
#![forbid(unsafe_code)]

use cyberspine_actions::{ActionProposal, Approval, ApprovalBook, OpenWorkspace};
use cyberspine_policy::{ACTION_OPEN_WORKSPACE, Policy, hex_digest};
use std::path::{Path, PathBuf};

mod receipt;
pub use receipt::{
    ActionKindCode, ExecutionReceipt, OutcomeCode, Reversibility, UndoIntent, UndoKindCode,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenError {
    IdentityUnverified,
    DispatchFailed,
}

pub trait Opener {
    fn open(&mut self, directory: &Path) -> Result<(), OpenError>;
}

#[cfg(any(windows, test))]
pub struct WindowsOpener;

#[cfg(any(windows, test))]
impl Opener for WindowsOpener {
    fn open(&mut self, _: &Path) -> Result<(), OpenError> {
        Err(OpenError::IdentityUnverified)
    }
}

#[test]
fn windows_opener_refuses_unverified_identity() {
    let opener: &mut dyn Opener = &mut WindowsOpener;
    assert_eq!(
        opener.open(Path::new(r"C:\fixture")),
        Err(OpenError::IdentityUnverified)
    );
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    WrongTarget,
    Authorization,
    InvalidDirectory,
    OutsideRoots,
    Opener(OpenError),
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

    /// Dispatch through the confirmed path and summarize the result of that attempt.
    pub fn execute_with_receipt(
        &mut self,
        book: &mut ApprovalBook,
        approval: Approval,
        candidate: &ActionProposal,
        policy: &Policy,
        now_ms: i64,
    ) -> (Result<(), Refusal>, ExecutionReceipt) {
        let outcome = self.execute(book, approval, candidate, policy, now_ms);
        (outcome, ExecutionReceipt::open_workspace(now_ms, outcome))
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
                .and_then(|()| self.open_confined())
        };
        self.audit.push(AuditRecord {
            action_kind: ACTION_OPEN_WORKSPACE,
            outcome,
            target_digest,
        });
        outcome
    }

    fn open_confined(&mut self) -> Result<(), Refusal> {
        let current = directory(&self.target)?;
        if !self.roots.iter().any(|root| current.starts_with(root)) {
            return Err(Refusal::OutsideRoots);
        }
        if current != self.resolved {
            return Err(Refusal::WrongTarget);
        }
        self.opener.open(&current).map_err(Refusal::Opener)
    }
}

#[cfg(test)]
mod tests;
