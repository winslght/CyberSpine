use super::{AuditSink, Clock, Command, Resident, ResidentController, Session, State};
use crate::{Agent, AgentProvider, ContextSnapshot, Error};
use cyberspine_core::PrivacyLevel;
use cyberspine_mcp::{
    CoarseResidentStatus, EpisodeKind, PendingProposalCountBucket, Provider, ResidentState,
    SensorStatus,
};
use cyberspine_memory::Kind;
use cyberspine_store::approvals::{Ledger, Transition};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    path::Path,
    sync::{Arc, Mutex, Weak},
};

/// Trusted host read handle for the same ledger the approval book writes.
pub struct PendingReviews(Ledger);

impl PendingReviews {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let file = path.metadata().map_err(|_| Error::Unavailable)?;
        if !file.is_file() || file.len() == 0 {
            return Err(Error::Unavailable);
        }
        Ok(Self(Ledger::open(path)?))
    }

    fn count_up_to_two(&self, now: i64) -> Result<usize, Error> {
        let mut proposals = BTreeMap::new();
        // This is also the workspace approval book's ledger, including WinUI
        // trials. Count each pending proposal here once. The verified ledger
        // lets us project expiry at read time without a write or timer.
        for record in self.0.records()? {
            if record.at_ms > now {
                return Err(Error::Unavailable);
            }
            match (proposals.entry(record.id), record.metadata.transition) {
                (Entry::Vacant(slot), Transition::Proposed { expires_at_ms, .. }) => {
                    slot.insert((expires_at_ms, false));
                }
                (Entry::Occupied(mut slot), Transition::Pending { .. }) => {
                    slot.get_mut().1 = true;
                }
                (
                    Entry::Occupied(mut slot),
                    Transition::Approved
                    | Transition::Rejected { .. }
                    | Transition::Dismissed { .. }
                    | Transition::Consumed
                    | Transition::Expired,
                ) => slot.get_mut().1 = false,
                _ => return Err(Error::Unavailable),
            }
        }
        Ok(proposals
            .values()
            .filter(|&&(expires_at, pending)| pending && now < expires_at)
            .take(2)
            .count())
    }
}

impl<A: AuditSink> ResidentController<A> {
    /// Start a local read host with the same allowlist as standalone agent reads.
    pub fn open_read_host(
        clock: Clock,
        audit: A,
        path: &Path,
        allowlist: &[u8],
    ) -> Result<Self, Error> {
        let agent = Agent::open_for_reads(path, allowlist)?;
        let mut host = Self::with_agent(clock, Resident::new(None), audit, agent);
        host.start(clock);
        Ok(host)
    }

    /// Read the resident under a fresh trusted session observation. The host
    /// supplies the count of active reviews from its authoritative queue.
    /// A missing queue or unreadable count must be passed as None.
    pub fn audited_coarse_status(
        &mut self,
        clock: Clock,
        session: Session,
        pending_reviews: Option<usize>,
    ) -> Option<CoarseResidentStatus> {
        self.project_coarse_status(clock, session, || pending_reviews.ok_or(Error::Unavailable))
    }

    fn project_coarse_status(
        &mut self,
        clock: Clock,
        session: Session,
        pending_reviews: impl FnOnce() -> Result<usize, Error>,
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
                let pending_proposal_count_bucket = match pending_reviews()? {
                    0 => PendingProposalCountBucket::Zero,
                    1 => PendingProposalCountBucket::One,
                    _ => PendingProposalCountBucket::TwoOrMore,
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

    /// Attach the host's approval ledger to the audited local read surface.
    pub fn read_provider_with_approvals<F>(
        owner: &Arc<Mutex<Self>>,
        approvals: Option<PendingReviews>,
        observe: F,
    ) -> Result<impl Provider + use<A, F>, Error>
    where
        A: Send + 'static,
        F: Fn() -> Option<(Clock, Session)> + Send + Sync + 'static,
    {
        Self::read_approval_status(owner, approvals, observe, false)
    }

    /// The desktop read surface stops observing the OS during a full interruption.
    pub fn read_running_provider_with_approvals<F>(
        owner: &Arc<Mutex<Self>>,
        approvals: Option<PendingReviews>,
        observe: F,
    ) -> Result<impl Provider + use<A, F>, Error>
    where
        A: Send + 'static,
        F: Fn() -> Option<(Clock, Session)> + Send + Sync + 'static,
    {
        Self::read_approval_status(owner, approvals, observe, true)
    }

    fn read_approval_status<F>(
        owner: &Arc<Mutex<Self>>,
        approvals: Option<PendingReviews>,
        observe: F,
        running_only: bool,
    ) -> Result<impl Provider + use<A, F>, Error>
    where
        A: Send + 'static,
        F: Fn() -> Option<(Clock, Session)> + Send + Sync + 'static,
    {
        let reads = owner
            .lock()
            .map_err(|_| Error::Unavailable)?
            .agent
            .provider();
        let approvals = Mutex::new(approvals);
        Ok(CoarseStatusProvider {
            owner: Arc::downgrade(owner),
            reads: Some(reads),
            read: move |resident: &mut Self| {
                if running_only && resident.policy.state() != State::Running {
                    return None;
                }
                let (clock, session) = observe()?;
                resident.project_coarse_status(clock, session, || {
                    approvals
                        .lock()
                        .map_err(|_| Error::Unavailable)?
                        .as_ref()
                        .ok_or(Error::Unavailable)?
                        .count_up_to_two(clock.unix_ms)
                })
            },
        })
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
            reads: None,
            read: move |resident: &mut Self| {
                let (clock, session, pending_reviews) = observe()?;
                resident.audited_coarse_status(clock, session, pending_reviews)
            },
        }
    }
}

struct CoarseStatusProvider<A: AuditSink, F> {
    owner: Weak<Mutex<ResidentController<A>>>,
    reads: Option<AgentProvider>,
    read: F,
}

impl<A, F> Provider for CoarseStatusProvider<A, F>
where
    A: AuditSink + Send + 'static,
    F: Fn(&mut ResidentController<A>) -> Option<CoarseResidentStatus> + Send + Sync + 'static,
{
    fn coarse_resident_status(&self) -> Option<CoarseResidentStatus> {
        let owner = self.owner.upgrade()?;
        let mut resident = owner.lock().ok()?;
        (self.read)(&mut resident)
    }

    fn snapshot(&self) -> Option<ContextSnapshot> {
        self.reads.as_ref()?.snapshot()
    }

    fn sensors(&self) -> Option<Vec<SensorStatus>> {
        self.reads.as_ref()?.sensors()
    }
}
