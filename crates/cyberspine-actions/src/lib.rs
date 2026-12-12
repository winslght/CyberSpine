//! Agent-owned, in-memory workspace approvals. No execution or transport.
//! Only the trusted native confirmation path may call approve or reject.

use cyberspine_core::{Proposal, RiskLevel, TimestampMs};
use cyberspine_policy::{ACTION_OPEN_WORKSPACE, Policy, PolicyDecision, hex_digest};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidId,
    DuplicatePair,
    Unregistered,
    Denied,
    InvalidTime,
    ClockRollback,
    DuplicateProposal,
    ScopeBusy,
    CoolingDown,
    InvalidTransition,
    ReusedNonce,
    BindingMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorkspaceId(String);
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OpenerId(String);

impl WorkspaceId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl OpenerId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn identifier(value: &str) -> Result<String, Error> {
    if !(1..=64).contains(&value.len())
        || !value.as_bytes()[0].is_ascii_lowercase()
        || !value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::InvalidId);
    }
    Ok(value.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OpenWorkspace {
    pub workspace_id: WorkspaceId,
    pub opener_id: OpenerId,
}

impl OpenWorkspace {
    pub fn new(workspace: &str, opener: &str) -> Result<Self, Error> {
        Ok(Self {
            workspace_id: WorkspaceId(identifier(workspace)?),
            opener_id: OpenerId(identifier(opener)?),
        })
    }
}

#[derive(Default)]
pub struct Registry(BTreeSet<OpenWorkspace>);

impl Registry {
    pub fn register(&mut self, pair: OpenWorkspace) -> Result<(), Error> {
        if !self.0.insert(pair) {
            return Err(Error::DuplicatePair);
        }
        Ok(())
    }
}

/// All sources have proposal authority only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    LocalMind,
    TopBrain,
    McpClient,
}

impl Source {
    fn tag(self) -> &'static str {
        match self {
            Self::LocalMind => "local_mind",
            Self::TopBrain => "top_brain",
            Self::McpClient => "mcp_client",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProposalId(pub u128);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionProposal {
    pub id: ProposalId,
    pub source: Source,
    pub action: OpenWorkspace,
    pub created_at_ms: TimestampMs,
    pub expires_at_ms: TimestampMs,
}

impl ActionProposal {
    fn check_policy(&self, policy: &Policy, now: TimestampMs) -> Result<(), Error> {
        let proposal = Proposal {
            id: self.id.0.to_string(),
            requested_by: self.source.tag().into(),
            action_kind: ACTION_OPEN_WORKSPACE.into(),
            risk: RiskLevel::Low,
            parameters: serde_json::json!({
                "workspace": self.action.workspace_id.0,
                "opener": self.action.opener_id.0,
            }),
            created_at_ms: self.created_at_ms,
            expires_at_ms: self.expires_at_ms,
        };
        match policy.evaluate_proposal(&proposal, now) {
            PolicyDecision::RequiresConfirmation => Ok(()),
            PolicyDecision::Denied { .. } => Err(Error::Denied),
        }
    }

    fn canonical(&self) -> Vec<u8> {
        let mut bytes = b"cyberspine/open_workspace/low/v1\0".to_vec();
        bytes.extend(self.id.0.to_be_bytes());
        bytes.extend(self.created_at_ms.to_be_bytes());
        bytes.extend(self.expires_at_ms.to_be_bytes());
        for field in [
            self.source.tag(),
            &self.action.workspace_id.0,
            &self.action.opener_id.0,
        ] {
            bytes.push(field.len() as u8); // fixed tags and validated IDs fit in one byte
            bytes.extend(field.as_bytes());
        }
        bytes
    }

    fn binding(&self, nonce: NonZeroU128) -> String {
        let mut bytes = self.canonical();
        bytes.extend(nonce.get().to_be_bytes());
        hex_digest(&bytes)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    Source(Source),
    Agent,
    NativeUser,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Proposed,
    Pending,
    Approved,
    Rejected,
    Expired,
    Consumed,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Event {
    pub id: ProposalId,
    pub proposal_hash: String,
    pub at_ms: TimestampMs,
    pub actor: Actor,
    pub state: State,
}

/// Opaque handle held by the trusted confirmation controller.
pub struct Challenge {
    id: ProposalId,
    binding: String,
}
pub struct Approval(Challenge);

enum Phase {
    Proposed,
    Pending(NonZeroU128),
    Approved(NonZeroU128),
}

struct Entry {
    proposal: ActionProposal,
    phase: Phase,
}

impl Entry {
    fn event(&self, state: State, actor: Actor, at_ms: TimestampMs) -> Event {
        Event {
            id: self.proposal.id,
            proposal_hash: hex_digest(&self.proposal.canonical()),
            at_ms,
            actor,
            state,
        }
    }

    fn pending_nonce(&self, challenge: &Challenge) -> Result<NonZeroU128, Error> {
        let Phase::Pending(nonce) = self.phase else {
            return Err(Error::InvalidTransition);
        };
        if self.proposal.binding(nonce) != challenge.binding {
            return Err(Error::BindingMismatch);
        }
        Ok(nonce)
    }
}

/// One instance per agent session. Terminal entries leave the active set.
/// IDs and nonces stay burned for the entire session.
pub struct ApprovalBook {
    registry: Registry,
    cooldown_ms: TimestampMs,
    last_ms: Option<TimestampMs>,
    active: BTreeMap<ProposalId, Entry>,
    ids: BTreeSet<ProposalId>,
    nonces: BTreeSet<NonZeroU128>,
    cooldowns: BTreeMap<OpenWorkspace, TimestampMs>,
    events: Vec<Event>,
}

/// A source may supply only a registered target. The agent assigns metadata.
///
/// ```compile_fail,E0599
/// use cyberspine_actions::{ProposalPort, Challenge};
/// fn self_approve(port: ProposalPort<'_>, challenge: &Challenge) {
///     port.approve(challenge, 10);
/// }
/// ```
pub struct ProposalPort<'a> {
    book: &'a mut ApprovalBook,
    policy: &'a Policy,
    source: Source,
    id: ProposalId,
    now: TimestampMs,
    expires_at_ms: TimestampMs,
}

impl ProposalPort<'_> {
    pub fn propose(self, action: OpenWorkspace) -> Result<(), Error> {
        let proposal = ActionProposal {
            id: self.id,
            source: self.source,
            action,
            created_at_ms: self.now,
            expires_at_ms: self.expires_at_ms,
        };
        self.book.propose(proposal, self.policy, self.now)
    }
}

impl ApprovalBook {
    pub fn port<'a>(
        &'a mut self,
        policy: &'a Policy,
        source: Source,
        id: ProposalId,
        now: TimestampMs,
        expires_at_ms: TimestampMs,
    ) -> ProposalPort<'a> {
        ProposalPort {
            book: self,
            policy,
            source,
            id,
            now,
            expires_at_ms,
        }
    }

    pub fn new(registry: Registry, cooldown_ms: TimestampMs) -> Result<Self, Error> {
        if cooldown_ms <= 0 {
            return Err(Error::InvalidTime);
        }
        Ok(Self {
            registry,
            cooldown_ms,
            last_ms: None,
            active: BTreeMap::new(),
            ids: BTreeSet::new(),
            nonces: BTreeSet::new(),
            cooldowns: BTreeMap::new(),
            events: Vec::new(),
        })
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Expiry runs before every command, even if the command then fails.
    pub fn advance(&mut self, now: TimestampMs) -> Result<(), Error> {
        if self.last_ms.is_some_and(|last| now < last) {
            return Err(Error::ClockRollback);
        }
        self.last_ms = Some(now);
        self.active.retain(|_, entry| {
            if now >= entry.proposal.expires_at_ms {
                self.events
                    .push(entry.event(State::Expired, Actor::Agent, now));
                return false;
            }
            true
        });
        Ok(())
    }

    fn propose(
        &mut self,
        proposal: ActionProposal,
        policy: &Policy,
        now: TimestampMs,
    ) -> Result<(), Error> {
        self.advance(now)?;
        if proposal.created_at_ms > now || proposal.expires_at_ms <= now {
            return Err(Error::InvalidTime);
        }
        if !self.registry.0.contains(&proposal.action) {
            return Err(Error::Unregistered);
        }
        proposal.check_policy(policy, now)?;
        if self.ids.contains(&proposal.id) {
            return Err(Error::DuplicateProposal);
        }
        if self
            .cooldowns
            .get(&proposal.action)
            .is_some_and(|until| now < *until)
        {
            return Err(Error::CoolingDown);
        }
        if self
            .active
            .values()
            .any(|e| e.proposal.action == proposal.action)
        {
            return Err(Error::ScopeBusy);
        }
        self.ids.insert(proposal.id);
        let actor = Actor::Source(proposal.source);
        let entry = Entry {
            proposal,
            phase: Phase::Proposed,
        };
        self.events.push(entry.event(State::Proposed, actor, now));
        self.active.insert(entry.proposal.id, entry);
        Ok(())
    }

    pub fn request_confirmation(
        &mut self,
        id: ProposalId,
        nonce: NonZeroU128,
        now: TimestampMs,
    ) -> Result<Challenge, Error> {
        self.advance(now)?;
        let entry = self.active.get_mut(&id).ok_or(Error::InvalidTransition)?;
        if !matches!(entry.phase, Phase::Proposed) {
            return Err(Error::InvalidTransition);
        }
        if !self.nonces.insert(nonce) {
            return Err(Error::ReusedNonce);
        }
        entry.phase = Phase::Pending(nonce);
        self.events
            .push(entry.event(State::Pending, Actor::Agent, now));
        Ok(Challenge {
            id,
            binding: entry.proposal.binding(nonce),
        })
    }

    /// Only present this snapshot to the native user.
    pub fn pending(&self, challenge: &Challenge) -> Result<&ActionProposal, Error> {
        let entry = self
            .active
            .get(&challenge.id)
            .ok_or(Error::InvalidTransition)?;
        entry.pending_nonce(challenge)?;
        Ok(&entry.proposal)
    }

    /// Trusted native user decision only. Never expose this method to a source.
    pub fn approve(&mut self, challenge: &Challenge, now: TimestampMs) -> Result<Approval, Error> {
        self.advance(now)?;
        let entry = self
            .active
            .get_mut(&challenge.id)
            .ok_or(Error::InvalidTransition)?;
        let nonce = entry.pending_nonce(challenge)?;
        entry.phase = Phase::Approved(nonce);
        self.events
            .push(entry.event(State::Approved, Actor::NativeUser, now));
        Ok(Approval(Challenge {
            id: challenge.id,
            binding: challenge.binding.clone(),
        }))
    }

    pub fn reject(&mut self, challenge: &Challenge, now: TimestampMs) -> Result<(), Error> {
        self.advance(now)?;
        let scope = self.pending(challenge)?.action.clone();
        let until = now.saturating_add(self.cooldown_ms);
        self.cooldowns.insert(scope, until);
        let entry = self
            .active
            .remove(&challenge.id)
            .expect("verified pending entry");
        self.events
            .push(entry.event(State::Rejected, Actor::NativeUser, now));
        Ok(())
    }

    /// Burns the approval. Performs no action.
    pub fn consume(
        &mut self,
        approval: &Approval,
        candidate: &ActionProposal,
        policy: &Policy,
        now: TimestampMs,
    ) -> Result<(), Error> {
        self.advance(now)?;
        let id = approval.0.id;
        let entry = self.active.get(&id).ok_or(Error::InvalidTransition)?;
        let Phase::Approved(nonce) = entry.phase else {
            return Err(Error::InvalidTransition);
        };
        if candidate.binding(nonce) != approval.0.binding || entry.proposal != *candidate {
            return Err(Error::BindingMismatch);
        }
        candidate.check_policy(policy, now)?;
        self.events
            .push(entry.event(State::Consumed, Actor::Agent, now));
        self.active.remove(&id);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
