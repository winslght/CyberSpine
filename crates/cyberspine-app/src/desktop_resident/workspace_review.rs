use cyberspine_actions::{
    ApprovalBook, Challenge, Error as ActionError, IdentityDigests, OpenWorkspace, ProposalId,
    Registry, Source, WorkspaceConfirmation,
};
use cyberspine_agent::{
    Error,
    resident::{
        proactivity_settings::Level,
        workspace::{IdentityError, WorkspaceIdentity},
    },
};
use cyberspine_core::review::{Outcome, Status, WorkspaceReview};
use cyberspine_executor::{ActionKindCode, Executor, OpenError, Opener, Refusal, WindowsOpener};
use cyberspine_ipc::{
    ActionReceipt, ApprovalFailure, DismissalActionKind, DismissalFailure, ExecutionFailure,
    JUDGEMENT_HISTORY_LIMIT, JudgementRound, MAX_JUDGEMENT_ROUNDS, MAX_PENDING_REVIEW_ITEMS,
    MAX_REVIEW_LABEL_BYTES, ReviewDetails, ReviewReason, SuggestionPresentation, TrialReply,
    TrialTarget, valid_trial_path,
};
use cyberspine_policy::Policy;
use cyberspine_topbrain::Cancellation;
use std::{
    collections::BTreeMap,
    num::NonZeroU128,
    path::{Path, PathBuf},
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

#[path = "workspace_review/receipt_audit.rs"]
mod receipt_audit;
use receipt_audit::ReceiptAudit;

#[path = "workspace_review/proactivity.rs"]
mod proactivity;
use proactivity::{Hint, SuggestionCooldown};

const REVIEW_MS: i64 = 60_000;
const EXPLORER_OPENER_IDENTITY: [u8; 32] = *b"windows-explorer/shell-execute/1";
// Preserve the existing cognition dismissal window. Use elapsed resident time
// so a wall-clock correction cannot end the window early or extend it.
const OPEN_WORKSPACE_DISMISSAL_COOLDOWN_MS: i64 = 60_000;

pub struct WorkspaceRegistration {
    pub display_name: String,
    pub path: PathBuf,
}

pub struct WorkspaceBinding {
    pub app: String,
    pub registration: WorkspaceRegistration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceBlocked {
    Unregistered,
    Ambiguous,
    InvalidDisplayName,
    Directory(IdentityError),
}

impl WorkspaceBlocked {
    pub fn message(self) -> &'static str {
        match self {
            Self::Unregistered => "No workspace is registered.",
            Self::Ambiguous => "More than one workspace registration matches this review.",
            Self::InvalidDisplayName => "The workspace display name is invalid.",
            Self::Directory(IdentityError::InvalidDirectory) => {
                "The registered path must be an absolute directory path."
            }
            Self::Directory(IdentityError::Missing) => "The registered workspace path is missing.",
            Self::Directory(IdentityError::Unavailable) => "The workspace identity is unavailable.",
            Self::Directory(IdentityError::Changed) => "The registered workspace identity changed.",
        }
    }
}

/// Trusted local card data. Keep the optional label intact when projecting the card.
pub struct WorkspaceReviewView<'a> {
    pub confirmation: WorkspaceConfirmation<'a>,
    pub blocked: Option<WorkspaceBlocked>,
    pub trial: Option<&'a TrialTarget>,
    pub details: ReviewDetails,
}

struct Pending {
    proposal_id: u128,
    target: usize,
    expires: i64,
    reason: ReviewReason,
    automatic_suggestion: bool,
    presentation: Option<SuggestionPresentation>,
    challenge: Challenge,
    blocked: Option<WorkspaceBlocked>,
    trial: Option<TrialTarget>,
    dialogue: Option<DialogueReview>,
}

struct DialogueReview {
    until: Instant,
    cancel: Cancellation,
    outcome: Sender<DialogueOutcome>,
}

#[derive(Debug, Clone, Copy)]
pub enum DialogueOutcome {
    ExecutionReceipt(ActionReceipt),
    ReceiptUnavailable(i64),
    Declined { at_ms: i64, rejected: bool },
    TimedOut(i64),
    Cancelled,
}

pub enum DialogueOffer {
    Pending {
        id: u128,
        label: String,
        until: Instant,
    },
    Unregistered,
    Ambiguous,
    WorkspaceUnavailable,
    Busy,
}

struct WorkspaceDismissal {
    proposal_id: u128,
    until_tick: i64,
    rejection: bool,
}

pub enum Offer {
    Pending,
    Suggested,
    Skipped,
    WorkspaceUnavailable,
}

struct Target {
    app: Option<String>,
    action: OpenWorkspace,
    workspace: Result<(PathBuf, WorkspaceIdentity), WorkspaceBlocked>,
    executor: Option<Executor<Box<dyn Opener + Send>>>,
    last_expired_proposal_id: Option<u128>,
    dismissal: Option<WorkspaceDismissal>,
    hint: Option<Hint>,
    suggestion_scope: String,
    label: Option<String>,
}

/// Owned by the desktop resident. The challenge and resolved path stay local.
pub struct WorkspaceReviews {
    book: ApprovalBook,
    targets: Vec<Target>,
    review_policy: Policy,
    receipt_audit: ReceiptAudit,
    pending: Vec<Pending>,
    dispatch_cancel: Option<Cancellation>,
    proactivity_root: Option<PathBuf>,
    proactivity_level: Level,
    suggestion_cooldowns: BTreeMap<String, Option<SuggestionCooldown>>,
}

impl WorkspaceReviews {
    /// The wake rule has no workspace selector. Exactly one registration can
    /// resolve its review, and duplicate entries count as multiple matches.
    pub fn open(path: &Path, registrations: &[WorkspaceRegistration]) -> Result<Self, Error> {
        Self::open_with_opener(path, registrations, WindowsOpener)
    }

    pub fn open_with_opener(
        path: &Path,
        registrations: &[WorkspaceRegistration],
        opener: impl Opener + Send + 'static,
    ) -> Result<Self, Error> {
        let registration = match registrations {
            [] => Err(WorkspaceBlocked::Unregistered),
            [entry] => Ok(entry),
            _ => Err(WorkspaceBlocked::Ambiguous),
        };
        Self::open_targets(path, [(None, registration, opener)], true)
    }

    pub fn open_for_resume(
        path: &Path,
        bindings: &[WorkspaceBinding],
        legacy_scope: bool,
    ) -> Result<Self, Error> {
        Self::open_for_resume_with_opener(path, bindings, legacy_scope, || WindowsOpener)
    }

    pub fn open_for_resume_with_opener<O: Opener + Send + 'static>(
        path: &Path,
        bindings: &[WorkspaceBinding],
        legacy_scope: bool,
        mut opener: impl FnMut() -> O,
    ) -> Result<Self, Error> {
        if bindings.is_empty() || (legacy_scope && bindings.len() != 1) {
            return Err(Error::Unavailable);
        }
        Self::open_targets(
            path,
            bindings.iter().map(|binding| {
                (
                    Some(binding.app.as_str()),
                    Ok(&binding.registration),
                    opener(),
                )
            }),
            legacy_scope,
        )
    }

    fn open_targets<'a, O: Opener + Send + 'static>(
        path: &Path,
        entries: impl IntoIterator<
            Item = (
                Option<&'a str>,
                Result<&'a WorkspaceRegistration, WorkspaceBlocked>,
                O,
            ),
        >,
        legacy_scope: bool,
    ) -> Result<Self, Error> {
        let mut registry = Registry::new(1);
        let mut targets = Vec::new();
        let mut review_policy = Policy::default();
        for (app, registration, opener) in entries {
            // The previous single-workspace mode retains its existing ledger scope.
            // App-based scopes stay stable across configuration reordering and restarts.
            let key = match app {
                Some(app) if !legacy_scope => {
                    let digest = cyberspine_policy::hex_digest(app.to_ascii_lowercase().as_bytes());
                    format!("w{}", &digest[..63])
                }
                _ => "registered-workspace".to_owned(),
            };
            let action =
                OpenWorkspace::new(&key, "windows-explorer").map_err(|_| Error::Unavailable)?;
            let mut executor = None;
            let workspace = registration.and_then(|entry| {
                if app.is_some() && entry.display_name.trim().len() > MAX_REVIEW_LABEL_BYTES {
                    return Err(WorkspaceBlocked::InvalidDisplayName);
                }
                let identity =
                    WorkspaceIdentity::read(&entry.path).map_err(WorkspaceBlocked::Directory)?;
                let target = identity.canonical_path();
                let opener: Box<dyn Opener + Send> = Box::new(opener);
                let registered =
                    Executor::register(action.clone(), target, &[target.to_owned()], opener)
                        .map_err(|_| WorkspaceBlocked::Directory(IdentityError::Unavailable))?;
                registry
                    .register_named(
                        action.clone(),
                        IdentityDigests {
                            target: identity.digest(),
                            opener: EXPLORER_OPENER_IDENTITY,
                        },
                        &entry.display_name,
                    )
                    .map_err(|_| WorkspaceBlocked::InvalidDisplayName)?;
                executor = Some(registered);
                Ok((entry.path.clone(), identity))
            });
            if workspace.is_err() {
                registry
                    .register(
                        action.clone(),
                        IdentityDigests {
                            target: [0; 32],
                            opener: [0; 32],
                        },
                    )
                    .map_err(|_| Error::Unavailable)?;
            }
            let suggestion_scope = workspace.as_ref().map_or_else(
                |_| key.clone(),
                |(_, identity)| {
                    format!(
                        "directory:{}",
                        cyberspine_policy::hex_digest(&identity.digest())
                    )
                },
            );
            review_policy.approved_workspaces.insert(key);
            targets.push(Target {
                app: app.map(str::to_owned),
                action,
                workspace,
                executor,
                last_expired_proposal_id: None,
                dismissal: None,
                hint: None,
                suggestion_scope,
                label: registration
                    .ok()
                    .map(|entry| entry.display_name.trim().to_owned()),
            });
        }
        Ok(Self {
            book: ApprovalBook::open(path, registry, REVIEW_MS).map_err(|_| Error::Unavailable)?,
            targets,
            review_policy,
            receipt_audit: ReceiptAudit::open(path)?,
            pending: Vec::new(),
            dispatch_cancel: None,
            proactivity_root: None,
            proactivity_level: Level::Delegate,
            suggestion_cooldowns: BTreeMap::new(),
        })
    }

    pub fn observe(&mut self, now: i64, tick: i64, edge: bool) -> Result<(), Error> {
        if self.proactivity_root.is_some() {
            if edge {
                return self
                    .offer_suggestion(now, tick, 0, ReviewReason::ForegroundActivity)
                    .map(|_| ());
            }
            let _ = self.expire_hints(now);
        }
        self.offer(
            now,
            tick,
            edge.then_some(ReviewReason::ForegroundActivity),
            None,
            0,
            None,
        )
        .map(|_| ())
    }

    pub fn offer_judgement(&mut self, now: i64, tick: i64, id: u128) -> Result<bool, Error> {
        self.offer(
            now,
            tick,
            Some(ReviewReason::ModelAdvice),
            Some(id),
            0,
            None,
        )
        .map(|offer| matches!(offer, Offer::Pending))
    }

    pub fn start_trial(&mut self, now: i64) -> TrialReply {
        // The trial request carries no workspace selector.
        let [target] = self.targets.as_slice() else {
            return TrialReply::WorkspaceUnavailable;
        };
        let Ok((_, identity)) = &target.workspace else {
            return TrialReply::WorkspaceUnavailable;
        };
        let Some(path) = identity.canonical_path().to_str() else {
            return TrialReply::WorkspaceUnavailable;
        };
        let path = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else {
            path.strip_prefix(r"\\?\")
                .filter(|local| local.as_bytes().get(1) == Some(&b':'))
                .unwrap_or(path)
                .to_owned()
        };
        if !valid_trial_path(&path) || check_workspace(&target.workspace).is_err() {
            return TrialReply::WorkspaceUnavailable;
        }
        match self.offer(now, 0, Some(ReviewReason::Trial), None, 0, Some(path)) {
            Ok(Offer::Pending) => TrialReply::Started,
            Ok(Offer::Skipped | Offer::Suggested) => TrialReply::Busy,
            Ok(Offer::WorkspaceUnavailable) => TrialReply::WorkspaceUnavailable,
            Err(_) => TrialReply::Unavailable,
        }
    }

    /// The model has no selector. Resolve exactly one registration in the resident.
    pub fn offer_dialogue(
        &mut self,
        now: i64,
        tick: i64,
        cancel: Cancellation,
        outcome: Sender<DialogueOutcome>,
    ) -> Result<DialogueOffer, Error> {
        let target = match self.targets.as_slice() {
            [] => return Ok(DialogueOffer::Unregistered),
            [target] => target,
            _ => return Ok(DialogueOffer::Ambiguous),
        };
        match check_workspace(&target.workspace) {
            Ok(()) => {}
            Err(WorkspaceBlocked::Unregistered) => return Ok(DialogueOffer::Unregistered),
            Err(WorkspaceBlocked::Ambiguous) => return Ok(DialogueOffer::Ambiguous),
            Err(_) => return Ok(DialogueOffer::WorkspaceUnavailable),
        }
        let until = Instant::now() + Duration::from_millis(REVIEW_MS as u64);
        match self.offer_resume(now, tick, 0, ReviewReason::DialogueRequest)? {
            Offer::Pending => {}
            Offer::Skipped | Offer::Suggested => return Ok(DialogueOffer::Busy),
            Offer::WorkspaceUnavailable => return Ok(DialogueOffer::WorkspaceUnavailable),
        }
        let pending = self.pending.last_mut().expect("new dialogue review");
        pending.dialogue = Some(DialogueReview {
            until,
            cancel,
            outcome,
        });
        let id = pending.proposal_id;
        let label = self
            .book
            .workspace_confirmation(&pending.challenge, now)
            .ok()
            .and_then(|view| view.display_name)
            .filter(|name| name.len() <= MAX_REVIEW_LABEL_BYTES)
            .map(str::to_owned);
        if let Some(label) = label {
            return Ok(DialogueOffer::Pending { id, label, until });
        }
        // A card with an unrenderable target cannot safely ask for approval.
        self.cancel_dialogue(id, now);
        Ok(DialogueOffer::WorkspaceUnavailable)
    }

    pub fn cancel_dialogue(&mut self, id: u128, now: i64) {
        if let Some(index) = self
            .pending
            .iter()
            .position(|pending| pending.proposal_id == id && pending.dialogue.is_some())
        {
            let _ = self.close_dialogue(index, now, DialogueOutcome::Cancelled);
        }
    }

    fn close_dialogue(
        &mut self,
        index: usize,
        now: i64,
        outcome: DialogueOutcome,
    ) -> Result<(), Error> {
        let pending = self.pending.remove(index);
        let dialogue = pending.dialogue.expect("dialogue review");
        let expired = now >= pending.expires;
        if expired || matches!(outcome, DialogueOutcome::TimedOut(_)) {
            self.targets[pending.target].last_expired_proposal_id = Some(pending.proposal_id);
        }
        let _ = dialogue.outcome.send(outcome);
        // The live challenge is gone. Let the ledger expire it using real wall
        // time instead of recording a user dismissal for a local cancellation.
        if expired {
            let advanced = self.book.advance(now);
            self.book.drain_events();
            advanced.map_err(dismissal_error)?;
        }
        Ok(())
    }

    pub fn expire(&mut self, now: i64) -> Result<(), Error> {
        for index in (0..self.pending.len()).rev() {
            let pending = &self.pending[index];
            if let Some(dialogue) = &pending.dialogue {
                if dialogue.cancel.is_cancelled() {
                    self.close_dialogue(index, now, DialogueOutcome::Cancelled)?;
                    continue;
                }
                if now >= pending.expires || Instant::now() >= dialogue.until {
                    self.close_dialogue(index, now, DialogueOutcome::TimedOut(now))?;
                    continue;
                }
            }
            if now < pending.expires {
                continue;
            }
            let id = pending.proposal_id;
            let trial = pending.trial.is_some();
            if pending.automatic_suggestion
                && matches!(
                    self.book
                        .workspace_review(&pending.challenge, now)
                        .map_err(dismissal_error)?
                        .status,
                    Status::Closed(Outcome::Expired)
                )
            {
                self.record_suggestion_feedback(pending.target, pending.expires, None, false)?;
            }
            if trial {
                self.receipt_audit
                    .prepare()
                    .map_err(|_| Error::Unavailable)?;
                self.book.advance(now).map_err(dismissal_error)?;
                self.book.drain_events();
            }
            let pending = self.pending.remove(index);
            self.targets[pending.target].last_expired_proposal_id = Some(id);
            if trial {
                self.record_skip(id, now, ExecutionFailure::TimedOut)
                    .map_err(|_| Error::Unavailable)?;
            }
        }
        Ok(())
    }

    fn record_skip(
        &mut self,
        id: u128,
        now: i64,
        reason: ExecutionFailure,
    ) -> Result<(), ApprovalFailure> {
        self.receipt_audit.record(
            id,
            ActionReceipt {
                proposal_id: id,
                action_kind: DismissalActionKind::OpenWorkspace,
                at_ms: now,
                result: Err(reason),
            },
        )
    }

    pub fn write_judgement(&mut self, round: &JudgementRound) -> Result<(), Error> {
        self.receipt_audit.write_judgement(round)
    }

    pub fn recent_judgements(&self) -> Result<Vec<JudgementRound>, Error> {
        self.receipt_audit.read_judgements(MAX_JUDGEMENT_ROUNDS)
    }

    pub fn judgement_history(&self) -> Result<Vec<JudgementRound>, Error> {
        self.receipt_audit.read_judgements(JUDGEMENT_HISTORY_LIMIT)
    }

    pub fn new_judgement_id() -> Result<u128, Error> {
        random_id().map(NonZeroU128::get)
    }

    pub fn resume_target(&self, app: &str) -> Option<usize> {
        self.targets.iter().position(|target| {
            target
                .app
                .as_ref()
                .is_some_and(|name| name.eq_ignore_ascii_case(app))
        })
    }

    pub fn offer_resume(
        &mut self,
        now: i64,
        tick: i64,
        target: usize,
        reason: ReviewReason,
    ) -> Result<Offer, Error> {
        self.offer(now, tick, Some(reason), None, target, None)
    }

    pub fn withdraw_automatic_suggestion(&mut self, now: i64) {
        for target in &mut self.targets {
            target.hint = None;
        }
        self.withdraw_automatic_reviews(now);
    }

    fn withdraw_automatic_reviews(&mut self, now: i64) {
        for index in (0..self.pending.len()).rev() {
            let pending = &self.pending[index];
            if !pending.automatic_suggestion
                || now >= pending.expires
                || self
                    .book
                    .workspace_review(&pending.challenge, now)
                    .is_ok_and(|review| matches!(review.status, Status::Closed(_)))
            {
                continue;
            }
            let pending = self.pending.remove(index);
            // Remove the live challenge even when the ledger cannot close it.
            let _ = self.book.dismiss(&pending.challenge, now);
            self.book.drain_events();
        }
    }

    fn offer(
        &mut self,
        now: i64,
        tick: i64,
        reason: Option<ReviewReason>,
        judgement_id: Option<u128>,
        target: usize,
        trial_path: Option<String>,
    ) -> Result<Offer, Error> {
        // A transient audit failure may be recovered without another window request.
        let _ = self.receipt_audit.flush();
        self.expire(now)?;
        let Some(reason) = reason else {
            return Ok(Offer::Skipped);
        };
        if proactivity::is_workspace_suggestion(reason) {
            self.expire_hints(now)?;
            if self.suggestion_feedback_blocks(target, now, tick)?
                || self.suggestion_alias_busy(target)
            {
                return Ok(Offer::Skipped);
            }
        }
        let entry = self.targets.get(target).ok_or(Error::Unavailable)?;
        if (trial_path.is_none()
            && entry
                .dismissal
                .as_ref()
                .is_some_and(|record| tick < record.until_tick))
            || self.receipt_audit.legacy_scope_busy(now)
            || self.pending.len() >= MAX_PENDING_REVIEW_ITEMS
            // A decided ordinary review still reserves its own scope until the original expiry.
            || self.pending.iter().any(|pending| pending.target == target)
        {
            return Ok(Offer::Skipped);
        }
        let expires = now.checked_add(REVIEW_MS).ok_or(Error::Unavailable)?;
        let (id, source) = match judgement_id {
            Some(id) => (id, Source::TopBrain),
            None => (random_id()?.get(), Source::LocalMind),
        };
        let id = ProposalId(id);
        let nonce = random_id()?;
        let blocked = check_workspace(&entry.workspace).err();
        if (entry.app.is_some() || trial_path.is_some()) && blocked.is_some() {
            return Ok(Offer::WorkspaceUnavailable);
        }
        let result = self
            .book
            // The existing LocalMind source also covers deterministic local proposals.
            .port(&self.review_policy, source, id, now, expires)
            .propose(entry.action.clone())
            .and_then(|()| self.book.request_confirmation(id, nonce, now));
        self.book.drain_events();
        match result {
            Ok(challenge) => {
                self.pending.push(Pending {
                    proposal_id: id.0,
                    target,
                    expires,
                    reason,
                    automatic_suggestion: false,
                    presentation: None,
                    challenge,
                    blocked,
                    dialogue: None,
                    trial: trial_path.map(|path| TrialTarget {
                        path,
                        expires_at_ms: expires,
                    }),
                });
                self.targets[target].hint = None;
                Ok(Offer::Pending)
            }
            Err(ActionError::ScopeBusy | ActionError::CoolingDown | ActionError::RateLimited) => {
                Ok(Offer::Skipped)
            }
            Err(_) => Err(Error::Unavailable),
        }
    }

    /// Read the first held card for callers that inspect a single review.
    pub fn confirmation(&mut self, now: i64) -> Result<Option<WorkspaceReviewView<'_>>, Error> {
        self.expire_special_reviews(now)?;
        self.pending
            .first_mut()
            .map(|pending| {
                let target = &self.targets[pending.target];
                Self::review_view(&self.book, target, pending, now)
            })
            .transpose()
    }

    pub fn confirmation_for_target(
        &mut self,
        now: i64,
        target: usize,
    ) -> Result<Option<WorkspaceReviewView<'_>>, Error> {
        self.expire_special_reviews(now)?;
        self.pending
            .iter_mut()
            .find(|pending| pending.target == target)
            .map(|pending| Self::review_view(&self.book, &self.targets[target], pending, now))
            .transpose()
    }

    pub fn confirmations(&mut self, now: i64) -> Result<Vec<WorkspaceReviewView<'_>>, Error> {
        self.expire_special_reviews(now)?;
        // A retryable feedback write must not hide unrelated approval cards.
        let _ = self.expire_hints(now);
        self.pending
            .iter_mut()
            .map(|pending| {
                let target = &self.targets[pending.target];
                Self::review_view(&self.book, target, pending, now)
            })
            .collect()
    }

    fn expire_special_reviews(&mut self, now: i64) -> Result<(), Error> {
        if self
            .pending
            .iter()
            .any(|pending| pending.trial.is_some() || pending.dialogue.is_some())
        {
            self.expire(now)?;
        }
        Ok(())
    }

    /// Once blocked, a pending review stays blocked for its lifetime.
    fn review_view<'a>(
        book: &'a ApprovalBook,
        target: &Target,
        pending: &'a mut Pending,
        now: i64,
    ) -> Result<WorkspaceReviewView<'a>, Error> {
        let mut confirmation = book
            .workspace_confirmation(&pending.challenge, now)
            .map_err(|_| Error::Unavailable)?;
        if matches!(confirmation.review.status, Status::Pending { .. }) && pending.blocked.is_none()
        {
            pending.blocked = check_workspace(&target.workspace).err();
        }
        if pending.blocked.is_some() {
            confirmation.display_name = None;
        }
        Ok(WorkspaceReviewView {
            confirmation,
            blocked: pending.blocked,
            trial: pending.trial.as_ref(),
            details: ReviewDetails {
                reason: pending.reason,
                proactivity: pending.presentation,
                expires_at_ms: pending.expires,
            },
        })
    }

    /// Accept the explicit confirmation of the exact resident-held proposal.
    pub fn approve(&mut self, id: u128, now: i64) -> Result<ActionReceipt, ApprovalFailure> {
        self.approve_checked(id, now, || Ok(()))
    }

    /// The legacy feed omits reasons. Proactive actions require the WinUI approval path.
    pub fn approve_legacy(&mut self, id: u128, now: i64) -> Result<ActionReceipt, ApprovalFailure> {
        if self
            .pending
            .iter()
            .any(|pending| pending.proposal_id == id && pending.presentation.is_some())
        {
            return Err(ApprovalFailure::Blocked);
        }
        self.approve(id, now)
    }

    /// Require fresh context before recording approval and before dispatch.
    pub fn approve_checked(
        &mut self,
        id: u128,
        now: i64,
        mut check: impl FnMut() -> Result<(), ApprovalFailure>,
    ) -> Result<ActionReceipt, ApprovalFailure> {
        use ApprovalFailure::{Blocked, ClosedProposal, ExpiredProposal, Unavailable};

        let start = Instant::now();
        self.refresh_proactivity(now);
        self.expire_special_reviews(now).map_err(|_| Unavailable)?;
        let Some(index) = self
            .pending
            .iter()
            .position(|pending| pending.proposal_id == id)
        else {
            return Err(self.receipt_audit.inactive_proposal(id, now)?);
        };
        let pending = &mut self.pending[index];
        let view = Self::review_view(&self.book, &self.targets[pending.target], pending, now)
            .map_err(|_| Unavailable)?;
        let remaining = match view.confirmation.review.status {
            Status::Pending { remaining } => remaining,
            Status::Closed(Outcome::Expired) => return Err(ExpiredProposal),
            Status::Closed(_) => return Err(ClosedProposal),
        };
        if view.blocked.is_some() || view.confirmation.display_name.is_none() {
            return Err(Blocked);
        }
        // Recover a delayed write before allowing any further external action.
        self.receipt_audit.prepare()?;
        let trial = pending.trial.is_some();
        let dialogue = pending.dialogue.as_ref();
        let remaining = dialogue.map_or(remaining, |review| {
            remaining.min(review.until.saturating_duration_since(start))
        });
        let target = &mut self.targets[pending.target];
        let executor = target.executor.as_mut().ok_or(Blocked)?;
        let candidate = self
            .book
            .pending(&pending.challenge)
            .map_err(|_| Unavailable)?
            .clone();
        if start.elapsed() >= remaining {
            return Err(ExpiredProposal);
        }
        check()?;
        if start.elapsed() >= remaining {
            return Err(ExpiredProposal);
        }
        if dialogue.is_some_and(|review| review.cancel.is_cancelled()) {
            return Err(ClosedProposal);
        }
        let approval = self
            .book
            .approve(&pending.challenge, now)
            .map_err(|_| Unavailable)?;
        let mut dispatch_denial = None;
        let execution = executor.execute_checked(
            &mut self.book,
            approval,
            &candidate,
            &self.review_policy,
            now,
            || {
                check_workspace(&target.workspace).map_err(identity_open_error)?;
                if let Err(reason) = check() {
                    dispatch_denial = Some(reason);
                    return Err(OpenError::ApprovalContextChanged);
                }
                if start.elapsed() >= remaining {
                    return Err(OpenError::ApprovalExpired);
                }
                if dialogue.is_some_and(|review| review.cancel.is_cancelled()) {
                    return Err(OpenError::ApprovalContextChanged);
                }
                Ok(())
            },
        );
        self.book.drain_events();
        executor.drain_audit();
        let receipt = ActionReceipt {
            proposal_id: id,
            action_kind: match execution.action_kind() {
                ActionKindCode::OpenWorkspace => DismissalActionKind::OpenWorkspace,
            },
            at_ms: now,
            result: execution
                .result()
                .map_err(|reason| execution_failure(reason, &target.workspace)),
        };
        let finished = if trial || dialogue.is_some() {
            Some(self.pending.remove(index))
        } else {
            None
        };
        let recorded = self.receipt_audit.record(id, receipt);
        if let Some(dialogue) = finished.and_then(|pending| pending.dialogue) {
            let outcome = if recorded.is_ok() {
                DialogueOutcome::ExecutionReceipt(receipt)
            } else {
                DialogueOutcome::ReceiptUnavailable(now)
            };
            let _ = dialogue.outcome.send(outcome);
        }
        recorded?;
        // Keep the durable receipt compatible with existing receipt readers.
        // The original WinUI request gets the specific dispatch refusal.
        dispatch_denial.map_or(Ok(receipt), Err)
    }

    pub fn recent_receipts(&mut self) -> Result<Vec<ActionReceipt>, ApprovalFailure> {
        self.receipt_audit.recent()
    }

    /// Read the checked review for the first held challenge.
    pub fn current_review(&self, now: i64) -> Result<Option<WorkspaceReview>, Error> {
        self.pending
            .first()
            .map(|pending| self.book.workspace_review(&pending.challenge, now))
            .transpose()
            .map_err(dismissal_error)
    }

    pub fn current_review_for_target(
        &self,
        now: i64,
        target: usize,
    ) -> Result<Option<WorkspaceReview>, Error> {
        self.pending
            .iter()
            .find(|pending| pending.target == target)
            .map(|pending| self.book.workspace_review(&pending.challenge, now))
            .transpose()
            .map_err(dismissal_error)
    }

    pub fn dismissal_cooldown_active(&self, tick: i64) -> bool {
        self.targets.iter().any(|target| {
            target
                .dismissal
                .as_ref()
                .is_some_and(|record| tick < record.until_tick)
        })
    }

    /// Called under the resident lock when the dispatcher reserves a foreground consult.
    pub fn track_dispatch(&mut self, cancel: Cancellation) {
        self.dispatch_cancel = Some(cancel);
    }

    /// Close the exact live review. Return true only for a newly recorded dismissal.
    pub fn dismiss(
        &mut self,
        proposal_id: u128,
        now: i64,
        tick: i64,
    ) -> Result<bool, DismissalFailure> {
        self.decline(proposal_id, now, tick, false)
    }

    pub fn reject(
        &mut self,
        proposal_id: u128,
        now: i64,
        tick: i64,
    ) -> Result<bool, DismissalFailure> {
        self.decline(proposal_id, now, tick, true)
    }

    fn decline(
        &mut self,
        proposal_id: u128,
        now: i64,
        tick: i64,
        rejection: bool,
    ) -> Result<bool, DismissalFailure> {
        use DismissalFailure::{Denied, ExpiredProposal, Unavailable, UnknownProposal};

        self.refresh_proactivity(now);
        self.expire_special_reviews(now).map_err(|_| Unavailable)?;

        if let Some(result) = self.decline_hint(proposal_id, now, tick, rejection) {
            return result;
        }
        if let Some(record) = self
            .targets
            .iter()
            .filter_map(|target| target.dismissal.as_ref())
            .find(|record| tick < record.until_tick && record.proposal_id == proposal_id)
        {
            return if record.rejection == rejection {
                Ok(false)
            } else {
                Err(Denied)
            };
        }
        if self
            .targets
            .iter()
            .any(|target| target.last_expired_proposal_id == Some(proposal_id))
        {
            return Err(ExpiredProposal);
        }
        let index = self
            .pending
            .iter()
            .position(|pending| pending.proposal_id == proposal_id)
            .ok_or(UnknownProposal)?;
        let pending = &self.pending[index];
        if now >= pending.expires {
            return Err(ExpiredProposal);
        }
        let review = self
            .book
            .workspace_review(&pending.challenge, now)
            .map_err(|_| Unavailable)?;
        match review.status {
            Status::Pending { .. } => {}
            Status::Closed(Outcome::Expired) => return Err(ExpiredProposal),
            Status::Closed(_) => return Err(Denied),
        }
        let until_tick = tick
            .checked_add(OPEN_WORKSPACE_DISMISSAL_COOLDOWN_MS)
            .ok_or(Unavailable)?;
        let trial = pending.trial.is_some();
        if trial {
            if rejection {
                return Err(Denied);
            }
            self.receipt_audit.prepare().map_err(|_| Unavailable)?;
        }
        if proactivity::is_workspace_suggestion(pending.reason)
            && self.targets[pending.target].workspace.is_ok()
        {
            self.record_suggestion_feedback(pending.target, now, Some(tick), rejection)
                .map_err(|_| Unavailable)?;
        }
        let pending = &self.pending[index];
        let decision = if rejection {
            self.book.reject(&pending.challenge, now)
        } else {
            self.book.dismiss(&pending.challenge, now)
        };
        decision.map_err(|error| match dismissal_error(error) {
            Error::Rejected => Denied,
            _ => Unavailable,
        })?;
        self.book.drain_events();
        self.targets[pending.target].dismissal = Some(WorkspaceDismissal {
            proposal_id,
            until_tick,
            rejection,
        });
        if let Some(cancel) = self.dispatch_cancel.take() {
            cancel.cancel();
        }
        if pending.dialogue.is_some() {
            let pending = self.pending.remove(index);
            let _ = pending.dialogue.expect("dialogue review").outcome.send(
                DialogueOutcome::Declined {
                    at_ms: now,
                    rejected: rejection,
                },
            );
        } else if trial {
            self.pending.remove(index);
            self.record_skip(proposal_id, now, ExecutionFailure::Ignored)
                .map_err(|_| Unavailable)?;
        }
        Ok(true)
    }
}

fn dismissal_error(error: ActionError) -> Error {
    match error {
        ActionError::InvalidTransition | ActionError::BindingMismatch => Error::Rejected,
        _ => Error::Unavailable,
    }
}

fn check_workspace(
    workspace: &Result<(PathBuf, WorkspaceIdentity), WorkspaceBlocked>,
) -> Result<(), WorkspaceBlocked> {
    let (path, identity) = workspace.as_ref().map_err(|reason| *reason)?;
    identity.verify(path).map_err(WorkspaceBlocked::Directory)
}

fn identity_open_error(reason: WorkspaceBlocked) -> OpenError {
    match reason {
        WorkspaceBlocked::Directory(IdentityError::Missing) => OpenError::DirectoryMissing,
        WorkspaceBlocked::Directory(IdentityError::Changed) => OpenError::IdentityChanged,
        _ => OpenError::IdentityUnverified,
    }
}

fn execution_failure(
    refusal: Refusal,
    workspace: &Result<(PathBuf, WorkspaceIdentity), WorkspaceBlocked>,
) -> ExecutionFailure {
    let error = match refusal {
        Refusal::Authorization => return ExecutionFailure::AuthorizationFailed,
        Refusal::Opener(error) => error,
        Refusal::WrongTarget | Refusal::InvalidDirectory | Refusal::OutsideRoots => {
            return check_workspace(workspace).err().map_or(
                ExecutionFailure::DirectoryUnavailable,
                |reason| match identity_open_error(reason) {
                    OpenError::DirectoryMissing => ExecutionFailure::DirectoryMissing,
                    OpenError::IdentityChanged => ExecutionFailure::IdentityChanged,
                    _ => ExecutionFailure::DirectoryUnavailable,
                },
            );
        }
    };
    match error {
        OpenError::DirectoryMissing => ExecutionFailure::DirectoryMissing,
        OpenError::IdentityChanged => ExecutionFailure::IdentityChanged,
        OpenError::IdentityUnverified => ExecutionFailure::DirectoryUnavailable,
        OpenError::DispatchFailed => ExecutionFailure::OpenFailed,
        OpenError::PlatformUnavailable => ExecutionFailure::PlatformUnavailable,
        OpenError::ApprovalExpired => ExecutionFailure::ApprovalExpired,
        OpenError::ApprovalContextChanged => ExecutionFailure::AuthorizationFailed,
    }
}

fn random_id() -> Result<NonZeroU128, Error> {
    let mut bytes = [0; 16];
    fill_random(&mut bytes)?;
    NonZeroU128::new(u128::from_ne_bytes(bytes)).ok_or(Error::Unavailable)
}

#[cfg(unix)]
fn fill_random(bytes: &mut [u8; 16]) -> Result<(), Error> {
    use std::{fs::File, io::Read};

    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(bytes))
        .map_err(|_| Error::Unavailable)
}

#[cfg(windows)]
fn fill_random(bytes: &mut [u8; 16]) -> Result<(), Error> {
    use std::{ffi::c_void, ptr};

    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(algorithm: *mut c_void, buffer: *mut u8, size: u32, flags: u32) -> i32;
    }

    // The system provider requires a null handle. The buffer covers all size bytes.
    let status = unsafe {
        BCryptGenRandom(
            ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    (status == 0).then_some(()).ok_or(Error::Unavailable)
}
