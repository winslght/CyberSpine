use super::{AuditSink, Clock, Command, ResidentController, Session, State};
use crate::{ContextSnapshot, Error};
use cyberspine_core::PrivacyLevel;
use cyberspine_mcp::{
    CoarseResidentStatus, EpisodeKind, PendingProposalCountBucket, Provider, ResidentState,
    SensorStatus,
};
use cyberspine_memory::Kind;
use std::sync::{Arc, Mutex, Weak};

impl<A: AuditSink> ResidentController<A> {
    /// Read the resident under a fresh trusted session observation. The host
    /// supplies the count of active reviews from its authoritative queue.
    /// A missing queue or unreadable count must be passed as None.
    pub fn audited_coarse_status(
        &mut self,
        clock: Clock,
        session: Session,
        pending_reviews: Option<usize>,
    ) -> Option<CoarseResidentStatus> {
        self.apply(clock, Command::Tick);
        self.agent.provider().read(
            "coarse_resident_status",
            || Ok(clock.unix_ms),
            |state, now| {
                if session != Session::Unlocked
                    || self.policy.recovery().is_some()
                    || state.sensitive.is_lockdown()
                {
                    return Err(Error::Rejected);
                }
                let resident_state = match self.policy.state() {
                    State::Running => ResidentState::Running,
                    State::Paused(_) => ResidentState::Paused,
                    _ => return Err(Error::Unavailable),
                };
                let pending_proposal_count_bucket = match pending_reviews {
                    Some(0) => PendingProposalCountBucket::Zero,
                    Some(1) => PendingProposalCountBucket::One,
                    Some(_) => PendingProposalCountBucket::TwoOrMore,
                    None => return Err(Error::Unavailable),
                };
                let now = u64::try_from(now).map_err(|_| Error::Unavailable)?;
                let last_episode_kind = state
                    .memory
                    .latest_episode_kind(now, PrivacyLevel::Internal)?
                    .map(|kind| match kind {
                        Kind::Fact => EpisodeKind::Fact,
                        Kind::Hypothesis => EpisodeKind::Hypothesis,
                        Kind::Proposal => EpisodeKind::Proposal,
                        Kind::Approval => EpisodeKind::Approval,
                        Kind::ActionResult => EpisodeKind::ActionResult,
                    });
                Ok(CoarseResidentStatus {
                    state: resident_state,
                    pending_proposal_count_bucket,
                    last_episode_kind,
                })
            },
        )
    }

    /// Connect an in-process MCP bridge to the resident's coarse read.
    /// Sample the clock, session and review count for each call, while the
    /// resident is locked. The observation callback must not reenter it.
    pub fn coarse_status_provider(
        owner: &Arc<Mutex<Self>>,
        observe: impl Fn() -> Option<(Clock, Session, Option<usize>)> + Send + Sync + 'static,
    ) -> impl Provider
    where
        A: Send + 'static,
    {
        CoarseStatusProvider {
            owner: Arc::downgrade(owner),
            observe,
        }
    }
}

struct CoarseStatusProvider<A: AuditSink, F> {
    owner: Weak<Mutex<ResidentController<A>>>,
    observe: F,
}

impl<A, F> Provider for CoarseStatusProvider<A, F>
where
    A: AuditSink + Send + 'static,
    F: Fn() -> Option<(Clock, Session, Option<usize>)> + Send + Sync + 'static,
{
    fn coarse_resident_status(&self) -> Option<CoarseResidentStatus> {
        let owner = self.owner.upgrade()?;
        let mut resident = owner.lock().ok()?;
        let (clock, session, pending_reviews) = (self.observe)()?;
        resident.audited_coarse_status(clock, session, pending_reviews)
    }

    fn snapshot(&self) -> Option<ContextSnapshot> {
        None
    }

    fn sensors(&self) -> Option<Vec<SensorStatus>> {
        None
    }
}
