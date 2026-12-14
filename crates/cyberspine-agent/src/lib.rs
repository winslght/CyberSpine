//! Single-owner sensing and cognition with serialized, audited MCP reads.
use cyberspine_cognition::{CognitionLoop, Limits, LocalMind, Step, TopBrain};
use cyberspine_context::{GateConfig, SensoryGate};
use cyberspine_core::{Availability, ContextSnapshot, Fact, PrivacyLevel, TimestampMs};
use cyberspine_disclosure::{TaintSet, Verdict};
use cyberspine_mcp::{Provider, SensorStatus};
use cyberspine_sensing::{Sensor, SensorDescriptor, SensorRegistry};
use cyberspine_store::{Retention, Store, StoreError};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub mod memory;
pub mod resident;

pub use resident::ResidentController;

#[derive(Debug)]
pub enum Error {
    Unavailable,
    Rejected,
    Store(StoreError),
    Cognition(cyberspine_cognition::Error),
}

impl From<StoreError> for Error {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

fn now_ms() -> Result<TimestampMs, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| time.as_millis().try_into().ok())
        .ok_or(Error::Unavailable)
}

struct Registration {
    descriptor: SensorDescriptor,
    enabled: bool,
}

impl Registration {
    fn accepts(&self, fact: &Fact) -> bool {
        let d = &self.descriptor;
        self.enabled
            && fact.source == d.id
            && d.capabilities.contains(&fact.kind)
            && fact.privacy >= d.privacy
            && fact.privacy != PrivacyLevel::Restricted
            && fact.valid_until_ms.is_some()
            && fact.validate().is_ok()
            && fact.payload.as_object().is_some_and(|fields| {
                fields.iter().all(|(key, value)| {
                    !value.is_array()
                        && !value.is_object()
                        && d.collected_fields.contains(key)
                        && !d.never_collected_fields.contains(key)
                })
            })
    }
}

struct State {
    memory: memory::Memory,
    sensitive: TaintSet,
    store: Store,
    registrations: BTreeMap<String, Registration>,
    live_after: i64,
}

impl State {
    fn accepts(&self, fact: &Fact) -> bool {
        self.registrations
            .get(&fact.source)
            .is_some_and(|r| r.accepts(fact))
    }

    fn admit(&mut self, fact: &Fact, now: TimestampMs) -> Result<bool, Error> {
        if !self.accepts(fact) || fact.observed_at_ms > now || fact.is_expired_at(now) {
            return Err(Error::Rejected);
        }
        let fresh = self.store.append_audited_fact(fact, now)?;
        if fresh {
            self.memory.admitted(now, fact.privacy);
        }
        Ok(fresh)
    }

    fn live(&self, now: TimestampMs, ceiling: PrivacyLevel) -> Result<Vec<Fact>, Error> {
        let mut facts = self.store.current_facts_after(now, self.live_after)?;
        facts.retain(|fact| self.accepts(fact) && fact.privacy.may_enter_context(ceiling));
        Ok(facts)
    }

    fn snapshot(&self, now: TimestampMs) -> Result<ContextSnapshot, Error> {
        self.snapshot_for(now, PrivacyLevel::Internal)
    }

    fn snapshot_for(
        &self,
        now: TimestampMs,
        privacy_ceiling: PrivacyLevel,
    ) -> Result<ContextSnapshot, Error> {
        // Point-in-time reads must not consume each other's deduplication window.
        let mut snapshot = SensoryGate::new(GateConfig {
            privacy_ceiling,
            ..GateConfig::default()
        })
        .project(self.live(now, privacy_ceiling)?, vec![], now)
        .snapshot;
        for fact in &mut snapshot.facts {
            fact.dedupe_key = None;
            if let Some(end) = fact.valid_until_ms {
                snapshot.valid_until_ms = snapshot.valid_until_ms.min(end);
            }
        }
        Ok(snapshot)
    }

    fn sensors(&self, now: TimestampMs) -> Result<Vec<SensorStatus>, Error> {
        let facts = self.live(now, PrivacyLevel::Internal)?;
        Ok(self
            .registrations
            .iter()
            .map(|(id, registration)| {
                let availability = if !registration.enabled {
                    Availability::Unavailable
                } else {
                    cyberspine_sensing::batch_availability(
                        facts.iter().filter(|fact| fact.source == *id),
                    )
                };
                SensorStatus {
                    sensor_id: id.clone(),
                    enabled: registration.enabled,
                    availability,
                }
            })
            .collect())
    }
}

/// Public read host. Live sensing and model dispatch are confined to
/// ResidentController so callers cannot bypass settings via raw adapters.
pub struct Agent {
    registry: SensorRegistry,
    state: Arc<Mutex<State>>,
    cognition: CognitionLoop,
    cooldown: Duration,
}

impl Agent {
    pub fn new(store: Store, cooldown: Duration) -> Result<Self, Error> {
        let agent = Self::new_at(store, cooldown, now_ms()?)?;
        // Standalone read hosts have no controller to retry before admission.
        agent.state()?.store.flush_revocations()?;
        Ok(agent)
    }

    fn new_at(mut store: Store, cooldown: Duration, now: TimestampMs) -> Result<Self, Error> {
        store.verify_audit_chain()?;
        store.retain(now, Retention::default())?;
        Ok(Self {
            registry: SensorRegistry::new(),
            state: Arc::new(Mutex::new(State {
                memory: memory::Memory::default(),
                store,
                sensitive: TaintSet::default(),
                registrations: BTreeMap::new(),
                live_after: 0,
            })),
            cognition: CognitionLoop::new(Limits::default(), cooldown),
            cooldown,
        })
    }

    /// Own an existing ledger for a stdio session. Only descriptors from the
    /// local owner's allowlist participate in reads. No collectors are started.
    pub fn open_for_reads(path: &Path, allowlist: &[u8]) -> Result<Self, Error> {
        let descriptors: Vec<SensorDescriptor> =
            serde_json::from_slice(allowlist).map_err(|_| Error::Rejected)?;
        if !path.is_file() {
            return Err(Error::Unavailable);
        }
        let agent = Self::new(Store::open(path)?, Duration::ZERO)?;
        for descriptor in descriptors {
            agent.register_descriptor(descriptor, true)?;
        }
        Ok(agent)
    }

    fn state(&self) -> Result<MutexGuard<'_, State>, Error> {
        self.state.lock().map_err(|_| Error::Unavailable)
    }

    /// Replace the known session set, including for existing read handles.
    /// An empty entry blocks all fields. Never load these values from the ledger.
    pub fn set_sensitive(&mut self, values: Vec<String>) -> Result<(), Error> {
        self.state()?.sensitive = TaintSet::new(values);
        Ok(())
    }

    pub fn provider(&self) -> AgentProvider {
        AgentProvider(Arc::downgrade(&self.state))
    }

    /// The owner supplies the current local consent configuration on each start.
    fn register(&mut self, sensor: Box<dyn Sensor>, enabled: bool) -> Result<(), Error> {
        self.register_descriptor(sensor.descriptor().clone(), enabled)?;
        self.registry.register(sensor, enabled);
        Ok(())
    }

    fn register_descriptor(
        &self,
        descriptor: SensorDescriptor,
        enabled: bool,
    ) -> Result<(), Error> {
        let mut state = self.state()?;
        let id = &descriptor.id;
        if id.trim().is_empty()
            || state.registrations.contains_key(id)
            || descriptor.privacy == PrivacyLevel::Restricted
        {
            return Err(Error::Rejected);
        }
        if !enabled {
            state.store.clear_current_source(id)?;
        }
        state.registrations.insert(
            id.clone(),
            Registration {
                descriptor,
                enabled,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), Error> {
        if !self.registry.set_enabled(id, enabled) {
            return Err(Error::Rejected);
        }
        if !enabled {
            self.cognition = CognitionLoop::new(Limits::default(), self.cooldown);
        }
        let mut state = self.state()?;
        state
            .registrations
            .get_mut(id)
            .ok_or(Error::Rejected)?
            .enabled = enabled;
        if !enabled {
            // Episodes deliberately have no source IDs. Forget all windows
            // on revocation so they cannot reappear after re-enabling.
            state.memory = memory::Memory::default();
            state.store.clear_current_source(id)?;
        }
        Ok(())
    }

    /// Push one normalized reading from a trusted adapter. False means replay.
    #[cfg(test)]
    fn admit(&mut self, fact: &Fact) -> Result<bool, Error> {
        self.state()?.admit(fact, now_ms()?)
    }

    fn poll(&mut self) -> Result<usize, Error> {
        let batches = self.registry.collect_batches(now_ms()?);
        let mut state = self.state()?;
        let now = now_ms()?;
        let mut inserted = 0;
        for (id, facts) in batches {
            if facts.is_empty() {
                state.store.clear_current_source(&id)?;
            }
            for fact in facts {
                if fact.source != id {
                    return Err(Error::Rejected);
                }
                inserted += usize::from(state.admit(&fact, now)?);
            }
        }
        Ok(inserted)
    }

    /// Only local, authorized providers belong here. No execution or dispatch.
    #[cfg(test)]
    fn tick(&mut self, mind: &mut dyn LocalMind, brain: &mut dyn TopBrain) -> Result<Step, Error> {
        self.tick_at(now_ms()?, mind, brain)
    }

    #[cfg(test)]
    fn tick_at(
        &mut self,
        now: TimestampMs,
        mind: &mut dyn LocalMind,
        brain: &mut dyn TopBrain,
    ) -> Result<Step, Error> {
        self.tick_authorized(now, mind, Some(brain), &|| true)
    }

    fn tick_authorized(
        &mut self,
        now: TimestampMs,
        mind: &mut dyn LocalMind,
        brain: Option<&mut dyn TopBrain>,
        current: &dyn Fn() -> bool,
    ) -> Result<Step, Error> {
        let snapshot = self.state()?.snapshot(now)?;
        let mut guarded = GuardedBrain {
            state: &self.state,
            current,
            brain,
        };
        self.cognition
            .step(now, &snapshot, mind, &mut guarded)
            .map_err(Error::Cognition)
    }

    pub fn verify_audit(&self) -> Result<usize, Error> {
        Ok(self.state()?.store.verify_audit_chain()?)
    }
}

struct GuardedBrain<'a, 'b> {
    state: &'a Mutex<State>,
    current: &'a dyn Fn() -> bool,
    brain: Option<&'b mut dyn TopBrain>,
}

impl TopBrain for GuardedBrain<'_, '_> {
    fn plan(
        &mut self,
        request: cyberspine_cognition::TopBrainRequest<'_>,
    ) -> Result<cyberspine_cognition::TopBrainResponse, cyberspine_cognition::Error> {
        use cyberspine_cognition::Error as ModelError;
        let mut state = self
            .state
            .lock()
            .map_err(|_| ModelError::ProviderUnavailable)?;
        let sensitive = state.sensitive.clone();
        let allowed = (self.current)()
            && self.brain.is_some()
            && sensitive.with_gate(|gate| {
                gate.check_text(&request.escalation.question) == Verdict::Allow
                    && request
                        .evidence
                        .iter()
                        .all(|f| gate.check_kind(&f.kind) == Verdict::Allow)
            });
        let action = if allowed {
            "disclosure_attempt"
        } else {
            "disclosure_blocked"
        };
        state
            .store
            .append_audit(
                request.requested_at_ms,
                "agent",
                action,
                "top_brain",
                Value::Null,
            )
            .map_err(|_| ModelError::ProviderUnavailable)?;
        drop(state);
        if !allowed {
            return Err(ModelError::Privacy);
        }
        let brain = self.brain.as_deref_mut().ok_or(ModelError::Privacy)?;
        let response = sensitive.during_plan(|| brain.plan(request))?;
        if !(self.current)() {
            return Err(ModelError::Privacy);
        }
        Ok(response)
    }
}

#[derive(Clone)]
pub struct AgentProvider(Weak<Mutex<State>>);

impl AgentProvider {
    fn read<T>(
        &self,
        subject: &str,
        clock: impl FnOnce() -> Result<TimestampMs, Error>,
        project: impl FnOnce(&mut State, TimestampMs) -> Result<T, Error>,
    ) -> Option<T> {
        let owner = self.0.upgrade()?;
        let mut state = owner.lock().ok()?;
        let now = clock().ok()?;
        // Record the attempt even if a malformed head prevents projection.
        state
            .store
            .append_audit(now, "mcp", "context_read", subject, Value::Null)
            .ok()?;
        project(&mut state, now).ok()
    }

    fn snapshot_with_clock(
        &self,
        clock: impl FnOnce() -> Result<TimestampMs, Error>,
    ) -> Option<ContextSnapshot> {
        self.read("context_snapshot", clock, |state, now| {
            let mut view = state.snapshot(now)?;
            let dropped = state
                .sensitive
                .with_gate(|gate| cyberspine_mcp::filter_kinds(&mut view, gate));
            if dropped != 0 {
                state.store.append_audit(
                    now,
                    "mcp",
                    "disclosure_blocked",
                    "fact_kind",
                    Value::Null,
                )?;
            }
            Ok(view)
        })
    }
}

impl Provider for AgentProvider {
    fn snapshot(&self) -> Option<ContextSnapshot> {
        self.snapshot_with_clock(now_ms)
    }

    fn sensors(&self) -> Option<Vec<SensorStatus>> {
        self.read("sensor_status", now_ms, |state, now| state.sensors(now))
    }
}

/// Exercise both provider reads and verify the ephemeral ledger, then close it.
pub fn smoke() -> Result<usize, Error> {
    let mut agent = Agent::new(Store::open_in_memory()?, Duration::ZERO)?;
    agent.poll()?;
    let provider = agent.provider();
    provider.snapshot().ok_or(Error::Unavailable)?;
    provider.sensors().ok_or(Error::Unavailable)?;
    agent.verify_audit()
}

#[cfg(test)]
mod tests;
