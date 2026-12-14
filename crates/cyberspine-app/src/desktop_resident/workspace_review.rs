use cyberspine_actions::{
    ApprovalBook, Challenge, Error as ActionError, IdentityDigests, OpenWorkspace, ProposalId,
    Registry, Source, WorkspaceConfirmation,
};
use cyberspine_agent::{
    Error,
    resident::workspace::{IdentityError, WorkspaceIdentity},
};
use cyberspine_core::review::{Identity, Outcome, Status, WorkspaceReview};
use cyberspine_ipc::DismissalFailure;
use cyberspine_policy::Policy;
use cyberspine_topbrain::Cancellation;
use std::{
    num::NonZeroU128,
    path::{Path, PathBuf},
};

const REVIEW_MS: i64 = 60_000;
// Preserve the existing cognition dismissal window. Use elapsed resident time
// so a wall-clock correction cannot end the window early or extend it.
const OPEN_WORKSPACE_DISMISSAL_COOLDOWN_MS: i64 = 60_000;

pub struct WorkspaceRegistration {
    pub display_name: String,
    pub path: PathBuf,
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
}

struct Pending {
    proposal_id: u128,
    expires: i64,
    challenge: Challenge,
    blocked: Option<WorkspaceBlocked>,
}

struct WorkspaceDismissal {
    proposal_id: u128,
    until_tick: i64,
}

/// Owned by the desktop resident. The challenge and resolved path stay local.
pub struct WorkspaceReviews {
    book: ApprovalBook,
    action: OpenWorkspace,
    review_policy: Policy,
    workspace: Result<(PathBuf, WorkspaceIdentity), WorkspaceBlocked>,
    pending: Option<Pending>,
    last_expired_proposal_id: Option<u128>,
    dismissal: Option<WorkspaceDismissal>,
    dispatch_cancel: Option<Cancellation>,
}

impl WorkspaceReviews {
    /// The wake rule has no workspace selector. Exactly one registration can
    /// resolve its review, and duplicate entries count as multiple matches.
    pub fn open(path: &Path, registrations: &[WorkspaceRegistration]) -> Result<Self, Error> {
        // Keep task 136's opaque scope ID for dedupe and cooldown across restarts.
        let action = OpenWorkspace::new("unresolved-workspace", "review-only")
            .map_err(|_| Error::Unavailable)?;
        let mut registry = Registry::new(1);
        let workspace = match registrations {
            [] => Err(WorkspaceBlocked::Unregistered),
            [entry] => WorkspaceIdentity::read(&entry.path)
                .map_err(WorkspaceBlocked::Directory)
                .and_then(|identity| {
                    registry
                        .register_named(
                            action.clone(),
                            IdentityDigests {
                                target: identity.digest(),
                                opener: [0; 32],
                            },
                            &entry.display_name,
                        )
                        .map_err(|_| WorkspaceBlocked::InvalidDisplayName)?;
                    Ok((entry.path.clone(), identity))
                }),
            _ => Err(WorkspaceBlocked::Ambiguous),
        };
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
        let review_policy = Policy {
            approved_workspaces: [action.workspace_id.as_str().to_owned()].into(),
            ..Policy::default()
        };
        Ok(Self {
            book: ApprovalBook::open(path, registry, REVIEW_MS).map_err(|_| Error::Unavailable)?,
            action,
            review_policy,
            workspace,
            pending: None,
            last_expired_proposal_id: None,
            dismissal: None,
            dispatch_cancel: None,
        })
    }

    pub fn observe(&mut self, now: i64, tick: i64, edge: bool) -> Result<(), Error> {
        if let Some(expired) = self.pending.take_if(|pending| now >= pending.expires) {
            self.last_expired_proposal_id = Some(expired.proposal_id);
        }
        if !edge || self.dismissal_cooldown_active(tick) || self.pending.is_some() {
            return Ok(());
        }
        let expires = now.checked_add(REVIEW_MS).ok_or(Error::Unavailable)?;
        let id = ProposalId(random_id()?.get());
        let nonce = random_id()?;
        let blocked = check_workspace(&self.workspace).err();
        let result = self
            .book
            // The existing LocalMind source also covers deterministic local proposals.
            .port(&self.review_policy, Source::LocalMind, id, now, expires)
            .propose(self.action.clone())
            .and_then(|()| self.book.request_confirmation(id, nonce, now));
        self.book.drain_events();
        match result {
            Ok(challenge) => {
                self.pending = Some(Pending {
                    proposal_id: id.0,
                    expires,
                    challenge,
                    blocked,
                })
            }
            Err(ActionError::ScopeBusy | ActionError::CoolingDown | ActionError::RateLimited) => {}
            Err(_) => return Err(Error::Unavailable),
        }
        Ok(())
    }

    /// Read the resident's current card and recheck the registered directory.
    /// Once blocked, a pending review stays blocked for its lifetime.
    pub fn confirmation(&mut self, now: i64) -> Result<Option<WorkspaceReviewView<'_>>, Error> {
        let Some(pending) = &mut self.pending else {
            return Ok(None);
        };
        let mut confirmation = self
            .book
            .workspace_confirmation(&pending.challenge, now)
            .map_err(|_| Error::Unavailable)?;
        if matches!(confirmation.review.status, Status::Pending { .. }) && pending.blocked.is_none()
        {
            pending.blocked = check_workspace(&self.workspace).err();
        }
        if pending.blocked.is_some() {
            confirmation.display_name = None;
        }
        Ok(Some(WorkspaceReviewView {
            confirmation,
            blocked: pending.blocked,
        }))
    }

    /// Record an explicit confirmation from the trusted host. The host checks
    /// the local session and card interaction before calling with the shown identity.
    pub fn approve(&mut self, shown: Identity, now: i64) -> Result<(), Error> {
        let view = self.confirmation(now)?.ok_or(Error::Rejected)?;
        if view.confirmation.review.identity != shown
            || !matches!(view.confirmation.review.status, Status::Pending { .. })
            || view.confirmation.display_name.is_none()
        {
            return Err(Error::Rejected);
        }
        let pending = self.pending.as_ref().ok_or(Error::Rejected)?;
        self.book
            .approve(&pending.challenge, now)
            .map_err(|_| Error::Unavailable)?;
        self.book.drain_events();
        Ok(())
    }

    /// Read the checked review for the challenge held by this resident.
    pub fn current_review(&self, now: i64) -> Result<Option<WorkspaceReview>, Error> {
        self.pending
            .as_ref()
            .map(|pending| self.book.workspace_review(&pending.challenge, now))
            .transpose()
            .map_err(dismissal_error)
    }

    pub fn dismissal_cooldown_active(&self, tick: i64) -> bool {
        self.dismissal
            .as_ref()
            .is_some_and(|record| tick < record.until_tick)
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
        use DismissalFailure::{Denied, ExpiredProposal, Unavailable, UnknownProposal};

        if self.dismissal_cooldown_active(tick)
            && self
                .dismissal
                .as_ref()
                .is_some_and(|record| record.proposal_id == proposal_id)
        {
            return Ok(false);
        }
        if self.last_expired_proposal_id == Some(proposal_id) {
            return Err(ExpiredProposal);
        }
        let pending = self
            .pending
            .as_ref()
            .filter(|pending| pending.proposal_id == proposal_id)
            .ok_or(UnknownProposal)?;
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
        self.book
            .dismiss(&pending.challenge, now)
            .map_err(|error| match dismissal_error(error) {
                Error::Rejected => Denied,
                _ => Unavailable,
            })?;
        self.book.drain_events();
        self.dismissal = Some(WorkspaceDismissal {
            proposal_id,
            until_tick,
        });
        if let Some(cancel) = self.dispatch_cancel.take() {
            cancel.cancel();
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
