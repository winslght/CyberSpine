//! Synchronous host. No collector or provider can run between commands.
mod jobs;
mod projection;
use super::{Agent, ContextSnapshot, Error, Fact, LocalMind, Step, Store, TopBrain};
pub use cyberspine_resident::Session;
pub use cyberspine_resident::{Clock, Pause, SourceId};
use cyberspine_resident::{
    Command, LifecycleSnapshot, QuietHours, Resident, RestartPolicy, Startup, State,
};
use cyberspine_scheduler::Scheduler;
pub use cyberspine_scheduler::{Job, JobId, JobKind, MissedRun, Schedule};
pub use cyberspine_sensing::{Sensor, SensorDescriptor};
pub use jobs::JobOutcome;
pub use projection::{MAX_HISTORY_BYTES, MAX_HISTORY_ITEMS};
use std::{collections::BTreeMap, time::Duration};

/// Inputs to Store::append_audit, before the ledger assigns an ID and hashes.
#[derive(Debug, PartialEq, Eq)]
pub struct DropAudit {
    pub created_at_ms: i64,
    pub actor: &'static str,
    pub action: &'static str,
    pub subject: &'static str,
    pub detail: serde_json::Value,
}

pub trait AuditSink {
    fn record(&mut self, entry: DropAudit);
}

impl AuditSink for Vec<DropAudit> {
    fn record(&mut self, entry: DropAudit) {
        self.push(entry);
    }
}

pub struct ResidentController<A: AuditSink> {
    agent: Agent,
    scheduler: Scheduler,
    policy: Resident,
    bindings: BTreeMap<SourceId, String>,
    audit: A,
}

impl<A: AuditSink> ResidentController<A> {
    /// Only for a known first launch. Call start to open admission.
    pub fn new(
        clock: Clock,
        hours: Option<QuietHours>,
        cooldown: Duration,
        audit: A,
    ) -> Result<Self, Error> {
        let mut policy = Resident::new(hours);
        let _ = policy.apply(clock, Command::Tick);
        Self::build(clock, policy, cooldown, audit)
    }

    pub fn restart(
        clock: Clock,
        hours: Option<QuietHours>,
        cooldown: Duration,
        audit: A,
        saved: LifecycleSnapshot,
        policy: RestartPolicy,
    ) -> Result<Self, Error> {
        Self::build(
            clock,
            Resident::restart(hours, clock, saved, policy),
            cooldown,
            audit,
        )
    }

    fn build(clock: Clock, policy: Resident, cooldown: Duration, audit: A) -> Result<Self, Error> {
        Ok(Self {
            agent: Agent::new_at(Store::open_in_memory()?, cooldown, clock.unix_ms)?,
            policy,
            // Handlers run serially. Admit the whole batch without dropping
            // simultaneous one-shots due to the scheduler's batch limit.
            scheduler: Scheduler::new(std::num::NonZeroUsize::MAX, None),
            bindings: BTreeMap::new(),
            audit,
        })
    }

    pub fn set_sensitive(&mut self, values: Vec<String>) -> Result<(), Error> {
        self.agent.set_sensitive(values)
    }

    pub fn policy(&self) -> &Resident {
        &self.policy
    }

    pub fn audit(&self) -> &A {
        &self.audit
    }

    fn apply(&mut self, clock: Clock, command: Command) {
        // Faults remain visible via policy().recovery() until acknowledged.
        let _ = self.policy.apply(clock, command);
    }

    pub fn start(&mut self, clock: Clock) {
        self.apply(clock, Command::Start(Startup::FirstLaunch));
    }

    pub fn pause(&mut self, clock: Clock, mode: Pause) {
        self.apply(clock, Command::Pause(mode));
    }

    pub fn resume(&mut self, clock: Clock) {
        self.apply(clock, Command::Resume);
    }

    pub fn acknowledge_recovery(&mut self, clock: Clock) {
        self.apply(clock, Command::AcknowledgeRecovery);
    }

    pub fn stop(&mut self, clock: Clock) {
        self.apply(clock, Command::Shutdown);
        // All polls, calls and audit writes finish inline under &mut self.
        self.apply(clock, Command::DrainProgress(0));
    }

    /// The trusted host binds one collector to one policy ID, initially off.
    pub fn register(&mut self, id: SourceId, sensor: Box<dyn Sensor>) -> Result<(), Error> {
        if self.bindings.contains_key(&id) || self.policy.state() == State::Stopped {
            return Err(Error::Rejected);
        }
        let name = sensor.descriptor().id.clone();
        self.agent.register(sensor, false)?;
        self.bindings.insert(id, name);
        Ok(())
    }

    pub fn set_enabled(&mut self, clock: Clock, id: SourceId, enabled: bool) -> Result<(), Error> {
        let name = self.bindings.get(&id).ok_or(Error::Rejected)?;
        let _ = self.policy.apply(clock, Command::SetEnabled(id, enabled));
        if matches!(self.policy.state(), State::Starting | State::Stopped)
            || (enabled && self.policy.recovery().is_some())
            || self.policy.enabled(id) != enabled
        {
            return Err(Error::Rejected);
        }
        if let Err(error) = self.agent.set_enabled(name, enabled) {
            let _ = self.policy.apply(clock, Command::SetEnabled(id, false));
            return Err(error);
        }
        Ok(())
    }

    /// The adapter supplies its bound ID independently of the untrusted fact.
    pub fn admit(&mut self, clock: Clock, id: SourceId, fact: &Fact) -> Result<bool, Error> {
        self.apply(clock, Command::Tick);
        self.ingest(clock, Some(id), fact)
    }

    fn ingest(&mut self, clock: Clock, id: Option<SourceId>, fact: &Fact) -> Result<bool, Error> {
        let result = if id.is_some_and(|id| {
            self.policy.may_collect(id) && self.bindings.get(&id) == Some(&fact.source)
        }) {
            self.agent.state()?.admit(fact, clock.unix_ms)
        } else {
            Err(Error::Rejected)
        };
        if matches!(result, Err(Error::Rejected)) {
            self.audit.record(DropAudit {
                created_at_ms: clock.unix_ms,
                actor: "agent",
                action: "fact_dropped",
                subject: "sensor",
                detail: serde_json::Value::Null,
            });
        }
        result
    }

    pub fn poll(&mut self, clock: Clock) -> Result<usize, Error> {
        self.apply(clock, Command::Tick);
        if self.policy.state() != State::Running {
            return Ok(0);
        }
        let mut inserted = 0;
        for (name, facts) in self.agent.registry.collect_batches(clock.unix_ms) {
            let id = self
                .bindings
                .iter()
                .find_map(|(&id, bound)| (*bound == name).then_some(id));
            if facts.is_empty() {
                self.agent.state()?.store.clear_current_source(&name)?;
            }
            for fact in facts {
                match self.ingest(clock, id, &fact) {
                    Ok(fresh) => inserted += usize::from(fresh),
                    Err(Error::Rejected) => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(inserted)
    }

    /// Keep the provider inside the host so a read cannot outlive admission.
    pub fn audited_snapshot(&mut self, clock: Clock) -> Result<ContextSnapshot, Error> {
        self.apply(clock, Command::Tick);
        if self.policy.state() != State::Running {
            return Err(Error::Rejected);
        }
        self.agent
            .provider()
            .snapshot_with_clock(|| Ok(clock.unix_ms))
            .ok_or(Error::Unavailable)
    }

    /// Local snapshot companion only. Caller supplies trusted clearance.
    /// Never treat history as live facts or forward it to MCP or a model.
    pub fn audited_recall(
        &mut self,
        clock: Clock,
        session: Session,
        clearance: cyberspine_core::PrivacyLevel,
        limit: usize,
    ) -> Result<super::memory::MemoryView, Error> {
        self.apply(clock, Command::Tick);
        if self.policy.job_admission(session) != cyberspine_resident::JobAdmission::Open {
            return Err(Error::Rejected);
        }
        let now = u64::try_from(clock.unix_ms).map_err(|_| Error::Unavailable)?;
        let mut state = self.agent.state()?;
        state.store.append_audit(
            clock.unix_ms,
            "agent",
            "context_read",
            "memory",
            serde_json::Value::Null,
        )?;
        Ok(state.memory.view(now, clearance, limit))
    }

    #[cfg(test)]
    pub(crate) fn install_test_store(&mut self, store: Store) {
        self.agent.state().unwrap().store = store;
    }

    pub fn verify_audit(&self) -> Result<usize, Error> {
        self.agent.verify_audit()
    }

    /// Verify the chain and require null detail on every resident audit row.
    pub fn verify_empty_audit_details(&self) -> Result<usize, Error> {
        Ok(self.agent.state()?.store.verify_empty_audit_details()?)
    }

    pub fn tick(
        &mut self,
        clock: Clock,
        mind: &mut dyn LocalMind,
        brain: &mut dyn TopBrain,
    ) -> Result<Option<Step>, Error> {
        self.apply(clock, Command::Tick);
        if self.policy.state() != State::Running || self.policy.quiet() {
            return Ok(None);
        }
        self.agent.tick_at(clock.unix_ms, mind, brain).map(Some)
    }
}
