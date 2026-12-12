//! Agent-owned, workspace approvals. No execution or transport.
//! Only the trusted native confirmation path may call approve or reject.

use cyberspine_core::{Proposal, RiskLevel, TimestampMs};
use cyberspine_policy::{ACTION_OPEN_WORKSPACE, Policy, PolicyDecision, hex_digest};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Storage,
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

pub use cyberspine_store::approvals::Source;
use cyberspine_store::approvals::{Ledger, Metadata, Record, Transition};
use std::path::Path;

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
    snapshot: ActionProposal,
    binding: String,
}
pub struct Approval(Challenge);

fn scope(action: &OpenWorkspace) -> String {
    hex_digest(
        format!(
            "workspace/v1\0{}\0{}",
            action.workspace_id.0, action.opener_id.0
        )
        .as_bytes(),
    )
}

fn nonce_hash(nonce: NonZeroU128) -> String {
    hex_digest(&nonce.get().to_be_bytes())
}

struct Entry {
    source: Source,
    created: i64,
    hash: String,
    scope: String,
    expires: i64,
    binding_hash: Option<String>,
    approved: bool,
}

#[derive(Default)]
struct History {
    active: BTreeMap<ProposalId, Entry>,
    ids: BTreeSet<ProposalId>,
    nonces: BTreeSet<String>,
    cooldowns: BTreeMap<String, TimestampMs>,
}

impl History {
    fn replay(records: &[Record]) -> Result<Self, Error> {
        let mut history = Self::default();
        for record in records {
            let id = ProposalId(record.id);
            let hash = &record.metadata.proposal_hash;
            let step = &record.metadata.transition;
            if let Transition::Proposed {
                scope_hash,
                expires_at_ms,
                source,
            } = step
            {
                if !history.ids.insert(id) || *expires_at_ms <= record.at_ms {
                    return Err(Error::Storage);
                }
                history.active.insert(
                    id,
                    Entry {
                        source: *source,
                        created: record.at_ms,
                        hash: hash.clone(),
                        scope: scope_hash.clone(),
                        expires: *expires_at_ms,
                        binding_hash: None,
                        approved: false,
                    },
                );
                continue;
            }
            let entry = history.active.get_mut(&id).ok_or(Error::Storage)?;
            if entry.hash != *hash
                || (record.at_ms >= entry.expires) != matches!(step, Transition::Expired)
            {
                return Err(Error::Storage);
            }
            match step {
                Transition::Pending {
                    nonce_hash,
                    binding_hash,
                } if entry.binding_hash.is_none() && history.nonces.insert(nonce_hash.clone()) => {
                    entry.binding_hash = Some(binding_hash.clone());
                }
                Transition::Approved if entry.binding_hash.is_some() && !entry.approved => {
                    entry.approved = true
                }
                Transition::Rejected { until_ms }
                    if entry.binding_hash.is_some() && !entry.approved =>
                {
                    history.cooldowns.insert(entry.scope.clone(), *until_ms);
                    history.active.remove(&id);
                }
                Transition::Consumed if entry.approved => {
                    history.active.remove(&id);
                }
                Transition::Expired => {
                    history.active.remove(&id);
                }
                _ => return Err(Error::Storage),
            }
        }
        Ok(history)
    }

    fn check(&self, challenge: &Challenge, approved: bool) -> Result<&Entry, Error> {
        let entry = self
            .active
            .get(&challenge.snapshot.id)
            .ok_or(Error::InvalidTransition)?;
        if entry.approved != approved || entry.binding_hash.is_none() {
            return Err(Error::InvalidTransition);
        }
        if entry.binding_hash.as_ref() != Some(&hex_digest(challenge.binding.as_bytes()))
            || entry.hash != hex_digest(&challenge.snapshot.canonical())
        {
            return Err(Error::BindingMismatch);
        }
        Ok(entry)
    }
}

pub struct ApprovalBook {
    registry: Registry,
    cooldown_ms: TimestampMs,
    ledger: Ledger,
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
            ledger: Ledger::in_memory().map_err(|_| Error::Storage)?,
            events: Vec::new(),
        })
    }

    pub fn open(
        path: impl AsRef<Path>,
        registry: Registry,
        cooldown_ms: TimestampMs,
    ) -> Result<Self, Error> {
        if cooldown_ms <= 0 {
            return Err(Error::InvalidTime);
        }
        let ledger = Ledger::open(path).map_err(|_| Error::Storage)?;
        History::replay(&ledger.records().map_err(|_| Error::Storage)?)?;
        Ok(Self {
            registry,
            cooldown_ms,
            ledger,
            events: Vec::new(),
        })
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    fn command<T>(
        &mut self,
        now: i64,
        run: impl FnOnce(&History, &Registry, &mut Vec<Record>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut events = Vec::new();
        let result = self
            .ledger
            .update(now, |records, last, changes| {
                if last.is_some_and(|t| now < t) {
                    return Err(Error::ClockRollback);
                }
                let mut history = History::replay(records)?;
                history.active.retain(|id, entry| {
                    if now < entry.expires {
                        return true;
                    }
                    changes.push(record(*id, now, &entry.hash, Transition::Expired));
                    false
                });
                let result = run(&history, &self.registry, changes);
                events.extend(changes.iter().map(event));
                result
            })
            .map_err(|_| Error::Storage)?;
        self.events.extend(events);
        result
    }

    pub fn advance(&mut self, now: TimestampMs) -> Result<(), Error> {
        self.command(now, |_, _, _| Ok(()))
    }

    fn propose(
        &mut self,
        proposal: ActionProposal,
        policy: &Policy,
        now: i64,
    ) -> Result<(), Error> {
        self.command(now, |history, registry, changes| {
            if proposal.created_at_ms != now || proposal.expires_at_ms <= now {
                return Err(Error::InvalidTime);
            }
            if !registry.0.contains(&proposal.action) {
                return Err(Error::Unregistered);
            }
            proposal.check_policy(policy, now)?;
            if history.ids.contains(&proposal.id) {
                return Err(Error::DuplicateProposal);
            }
            let scope_hash = scope(&proposal.action);
            if history
                .cooldowns
                .get(&scope_hash)
                .is_some_and(|until| now < *until)
            {
                return Err(Error::CoolingDown);
            }
            if history
                .active
                .values()
                .any(|entry| entry.scope == scope_hash)
            {
                return Err(Error::ScopeBusy);
            }
            changes.push(record(
                proposal.id,
                now,
                &hex_digest(&proposal.canonical()),
                Transition::Proposed {
                    scope_hash,
                    source: proposal.source,
                    expires_at_ms: proposal.expires_at_ms,
                },
            ));
            Ok(())
        })
    }

    pub fn request_confirmation(
        &mut self,
        id: ProposalId,
        nonce: NonZeroU128,
        now: TimestampMs,
    ) -> Result<Challenge, Error> {
        self.command(now, |history, registry, changes| {
            let entry = history.active.get(&id).ok_or(Error::InvalidTransition)?;
            if entry.binding_hash.is_some() {
                return Err(Error::InvalidTransition);
            }
            let nonce_hash = nonce_hash(nonce);
            if history.nonces.contains(&nonce_hash) {
                return Err(Error::ReusedNonce);
            }
            let action = registry
                .0
                .iter()
                .find(|a| scope(a) == entry.scope)
                .ok_or(Error::Unregistered)?
                .clone();
            let snapshot = ActionProposal {
                id,
                action,
                source: entry.source,
                created_at_ms: entry.created,
                expires_at_ms: entry.expires,
            };
            if hex_digest(&snapshot.canonical()) != entry.hash {
                return Err(Error::BindingMismatch);
            }
            let binding = snapshot.binding(nonce);
            changes.push(record(
                id,
                now,
                &entry.hash,
                Transition::Pending {
                    nonce_hash,
                    binding_hash: hex_digest(binding.as_bytes()),
                },
            ));
            Ok(Challenge { snapshot, binding })
        })
    }

    pub fn pending<'a>(&self, challenge: &'a Challenge) -> Result<&'a ActionProposal, Error> {
        let history = History::replay(&self.ledger.records().map_err(|_| Error::Storage)?)?;
        history.check(challenge, false)?;
        if !self.registry.0.contains(&challenge.snapshot.action) {
            return Err(Error::Unregistered);
        }
        Ok(&challenge.snapshot)
    }

    pub fn approve(&mut self, challenge: &Challenge, now: TimestampMs) -> Result<Approval, Error> {
        self.command(now, |history, registry, changes| {
            let entry = history.check(challenge, false)?;
            if !registry.0.contains(&challenge.snapshot.action) {
                return Err(Error::Unregistered);
            }
            changes.push(record(
                challenge.snapshot.id,
                now,
                &entry.hash,
                Transition::Approved,
            ));
            Ok(Approval(Challenge {
                snapshot: challenge.snapshot.clone(),
                binding: challenge.binding.clone(),
            }))
        })
    }

    pub fn reject(&mut self, challenge: &Challenge, now: TimestampMs) -> Result<(), Error> {
        let until_ms = now.saturating_add(self.cooldown_ms);
        self.command(now, |history, _, changes| {
            let entry = history.check(challenge, false)?;
            changes.push(record(
                challenge.snapshot.id,
                now,
                &entry.hash,
                Transition::Rejected { until_ms },
            ));
            Ok(())
        })
    }

    /// Trusted controller must re-supply the original snapshot and nonce.
    pub fn recover_approval(
        &mut self,
        snapshot: &ActionProposal,
        nonce: NonZeroU128,
        now: TimestampMs,
    ) -> Result<Approval, Error> {
        self.command(now, |history, registry, _| {
            let challenge = Challenge {
                snapshot: snapshot.clone(),
                binding: snapshot.binding(nonce),
            };
            history.check(&challenge, true)?;
            if !registry.0.contains(&snapshot.action) {
                return Err(Error::Unregistered);
            }
            Ok(Approval(challenge))
        })
    }

    /// Burns the approval. Performs no action.
    pub fn consume(
        &mut self,
        approval: &Approval,
        candidate: &ActionProposal,
        policy: &Policy,
        now: TimestampMs,
    ) -> Result<(), Error> {
        self.command(now, |history, registry, changes| {
            let entry = history.check(&approval.0, true)?;
            if candidate != &approval.0.snapshot {
                return Err(Error::BindingMismatch);
            }
            if !registry.0.contains(&candidate.action) {
                return Err(Error::Unregistered);
            }
            candidate.check_policy(policy, now)?;
            changes.push(record(candidate.id, now, &entry.hash, Transition::Consumed));
            Ok(())
        })
    }
}

fn record(id: ProposalId, at_ms: i64, hash: &str, transition: Transition) -> Record {
    Record {
        id: id.0,
        at_ms,
        metadata: Metadata {
            proposal_hash: hash.into(),
            transition,
        },
    }
}

fn event(record: &Record) -> Event {
    let (state, actor) = match record.metadata.transition {
        Transition::Proposed { source, .. } => (State::Proposed, Actor::Source(source)),
        Transition::Pending { .. } => (State::Pending, Actor::Agent),
        Transition::Approved => (State::Approved, Actor::NativeUser),
        Transition::Rejected { .. } => (State::Rejected, Actor::NativeUser),
        Transition::Expired => (State::Expired, Actor::Agent),
        Transition::Consumed => (State::Consumed, Actor::Agent),
    };
    Event {
        id: ProposalId(record.id),
        proposal_hash: record.metadata.proposal_hash.clone(),
        at_ms: record.at_ms,
        actor,
        state,
    }
}

#[cfg(test)]
mod tests;
