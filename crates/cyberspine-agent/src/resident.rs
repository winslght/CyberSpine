//! Synchronous host. No collector or provider can run between commands.
mod coarse_status;
pub use coarse_status::PendingReviews;
mod daily_activity;
pub use daily_activity::DailyActivitySink;
pub mod desktop;
mod generation;
pub use generation::SourceCallback;
mod jobs;
mod mind;
pub mod policy_file;
pub mod proactivity_settings;
mod projection;
mod settings;
pub use mind::Metered;
pub use settings::{ConfirmationWitness, Consent, Settings, SettingsReview, SuggestionReview};
pub mod synthetic;
pub mod workspace;
pub mod workspace_registrations;

use super::{Agent, ContextSnapshot, Error, Fact, LocalMind, Step, Store, TopBrain};
use cyberspine_cognition::wake_gate::situation::SituationDecision;
use cyberspine_core::TimestampMs;
use cyberspine_disclosure::{TaintSet, Verdict};
use cyberspine_mcp::ResidentStatus;
pub use cyberspine_resident::Session;
pub use cyberspine_resident::daily_activity::DailyActivitySnapshot;
use cyberspine_resident::daily_activity::PollOutcome;
pub use cyberspine_resident::{Clock, Pause, SourceId, State as LifecycleState};
use cyberspine_resident::{
    Command, LifecycleSnapshot, QuietHours, Resident, RestartPolicy, Startup, State,
};
use cyberspine_scheduler::Scheduler;
pub use cyberspine_scheduler::{Job, JobId, JobKind, MissedRun, Schedule};
pub use cyberspine_sensing::{Sensor, SensorDescriptor};
use daily_activity::DailyActivity;
pub use jobs::JobOutcome;
pub use projection::{MAX_HISTORY_BYTES, MAX_HISTORY_ITEMS};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

const BEIJING_OFFSET_MINUTES: i16 = 480;

fn calendar_day(clock: Clock, offset_minutes_east: i16) -> Option<i64> {
    // Keep invalid clock samples unavailable. The configured offset selects the day.
    clock.valid_offset().then(|| {
        (clock.unix_ms.div_euclid(60_000) + i64::from(offset_minutes_east)).div_euclid(1440)
    })
}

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

/// Opaque Ask admission ticket. Exposes gate verdicts only; the sensitive
/// values themselves never leave the resident.
/// How long an unfinished Ask ticket may hold the single-flight slot.
/// After this, a new `begin_ask` may supersede it and `finish_ask` on the
/// old ticket is stale. Provider deadlines should stay well below this.
pub const ASK_TICKET_TTL_MS: i64 = 300_000;
/// Admission denials are audited at most once per this interval, so lock
/// probing is observable without letting a flood fsync the ledger.
const ASK_DENIAL_AUDIT_INTERVAL_MS: i64 = 60_000;

/// Trusted OS session state at call time. The adapter must bump `epoch`
/// on every lock/unlock transition so an Ask cannot finish admitted
/// across a lock boundary even if the session is unlocked again by then.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SessionContext {
    pub session: Session,
    pub epoch: u64,
}

impl SessionContext {
    pub fn unlocked(epoch: u64) -> Self {
        Self {
            session: Session::Unlocked,
            epoch,
        }
    }
    pub fn locked(epoch: u64) -> Self {
        Self {
            session: Session::Locked,
            epoch,
        }
    }
}

#[derive(Clone)]
pub struct AskScope {
    controller: Arc<()>,
    epoch: Arc<()>,
    session_epoch: u64,
}

impl PartialEq for AskScope {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.controller, &other.controller)
            && Arc::ptr_eq(&self.epoch, &other.epoch)
            && self.session_epoch == other.session_epoch
    }
}

pub struct AskTicket {
    stamp: generation::Stamp,
    taint: TaintSet,
    id: u64,
    scope: AskScope,
    issued_at_ms: i64,
}

impl AskTicket {
    pub fn scope(&self) -> AskScope {
        self.scope.clone()
    }

    pub fn allows_text(&self, text: &str) -> bool {
        self.taint
            .with_gate(|gate| gate.check_text(text) == Verdict::Allow)
    }

    pub fn allows_kind(&self, kind: &str) -> bool {
        self.taint
            .with_gate(|gate| gate.check_kind(kind) == Verdict::Allow)
    }

    pub fn answer_tainted(&self, text: &str) -> bool {
        self.taint.contains_taint(text)
    }
}

pub struct ResidentController<A: AuditSink> {
    agent: Agent,
    scheduler: Scheduler,
    policy: Resident,
    bindings: BTreeMap<SourceId, String>,
    desktop: Option<desktop::Desktop>,
    daily_activity: DailyActivity,
    audit: A,
    settings: Settings,
    generations: generation::Generations,
    pending: settings::Pending,
    /// Rotated on taint replacement and on leaving Running, so a ticket
    /// issued before either change can never finish admitted (no ABA).
    ask_epoch: Arc<()>,
    ask_controller: Arc<()>,
    ask_active: Option<(u64, i64)>,
    ask_next_id: u64,
    ask_last_denial_audit_ms: Option<i64>,
}

impl<A: AuditSink> ResidentController<A> {
    /// Only for a known first launch. Call start to open admission.
    pub fn new(
        clock: Clock,
        hours: Option<QuietHours>,
        cooldown: Duration,
        audit: A,
    ) -> Result<Self, Error> {
        Self::new_with_store(clock, hours, cooldown, audit, Store::open_in_memory()?)
    }

    /// Supply the resident ledger to recover revocations across launches.
    pub fn new_with_store(
        clock: Clock,
        hours: Option<QuietHours>,
        cooldown: Duration,
        audit: A,
        store: Store,
    ) -> Result<Self, Error> {
        Self::build(clock, Resident::new(hours), cooldown, audit, store)
    }

    pub fn restart(
        clock: Clock,
        hours: Option<QuietHours>,
        cooldown: Duration,
        audit: A,
        saved: LifecycleSnapshot,
        policy: RestartPolicy,
    ) -> Result<Self, Error> {
        Self::restart_with_store(
            clock,
            hours,
            cooldown,
            audit,
            saved,
            policy,
            Store::open_in_memory()?,
        )
    }

    /// Reopen the same ledger independently of lifecycle recovery policy.
    pub fn restart_with_store(
        clock: Clock,
        hours: Option<QuietHours>,
        cooldown: Duration,
        audit: A,
        saved: LifecycleSnapshot,
        policy: RestartPolicy,
        store: Store,
    ) -> Result<Self, Error> {
        Self::build(
            clock,
            Resident::restart(hours, clock, saved, policy),
            cooldown,
            audit,
            store,
        )
    }

    fn build(
        clock: Clock,
        policy: Resident,
        cooldown: Duration,
        audit: A,
        store: Store,
    ) -> Result<Self, Error> {
        let agent = Agent::new_at(store, cooldown, clock.unix_ms)?;
        Ok(Self::with_agent(clock, policy, audit, agent))
    }

    fn with_agent(clock: Clock, mut policy: Resident, audit: A, agent: Agent) -> Self {
        let settings = Settings::default();
        settings::configure(&mut policy, &settings, clock);
        let mut host = Self {
            settings,
            generations: generation::Generations::new(),
            pending: Default::default(),
            agent,
            policy,
            // Handlers run serially. Admit the whole batch without dropping
            // simultaneous one-shots due to the scheduler's batch limit.
            scheduler: Scheduler::new(std::num::NonZeroUsize::MAX, None),
            bindings: BTreeMap::new(),
            desktop: None,
            daily_activity: DailyActivity::default(),
            audit,
            ask_epoch: Arc::new(()),
            ask_controller: Arc::new(()),
            ask_active: None,
            ask_next_id: 1,
            ask_last_denial_audit_ms: None,
        };
        host.pending.started = clock.unix_ms;
        // A stalled audit must leave emergency stop and narrowing available.
        // Every widening retries the drain under the same state lock.
        let _ = host.flush_revocations();
        host
    }

    pub fn set_sensitive(&mut self, values: Vec<String>) -> Result<(), Error> {
        self.agent.set_sensitive(values)?;
        // Sensitivity changed: any in-flight Ask read the old rules and
        // its answer must be withheld, paraphrase included.
        self.ask_epoch = Arc::new(());
        Ok(())
    }

    /// Record an already-confirmed dismissal from the trusted local host.
    /// Use the proposal's action kind and the same wall clock as the poll loop.
    pub fn record_dismissal(&mut self, action_kind: &str, now: TimestampMs) {
        self.agent.cognition.record_dismissal(action_kind, now);
    }

    pub fn policy(&self) -> &Resident {
        &self.policy
    }

    pub fn audit(&self) -> &A {
        &self.audit
    }

    fn apply(&mut self, clock: Clock, command: Command) {
        // Faults remain visible via policy().recovery() until acknowledged.
        let was_running = self.policy.state() == State::Running;
        let _ = self.policy.apply(clock, command);
        // Pause/resume invalidates outstanding reads even at the same settings revision.
        if was_running && self.policy.state() != State::Running {
            let event = self
                .desktop
                .as_mut()
                .and_then(|desktop| desktop.interrupt_run());
            if let Ok(mut state) = self.agent.state() {
                state.live_after = state.store.live_position().unwrap_or(i64::MAX);
                if let Some(event) = event {
                    let at = self.policy.high_water_ms().unwrap_or(clock.unix_ms);
                    state.memory.record_work_session(at, event);
                }
            }
            for epoch in self.generations.sources.values_mut() {
                *epoch = Default::default();
            }
            // Pause/resume must not resurrect an Ask ticket (ABA), even
            // when no source epochs exist to rotate.
            self.ask_epoch = Arc::new(());
        }
    }

    /// Evaluate clock recovery before entering a platform collector.
    pub fn refresh_policy(&mut self, clock: Clock) {
        self.apply(clock, Command::Tick);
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
        if self.policy.state() == State::Stopped {
            return;
        }
        self.revoke_all(clock);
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

    #[cfg(test)]
    pub(crate) fn admit(&mut self, clock: Clock, id: SourceId, fact: &Fact) -> Result<bool, Error> {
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

    /// Counts for the current Beijing calendar day. A day without a completed,
    /// judged round returns NoData. Supply the current trusted wall clock.
    pub fn daily_activity_snapshot(&mut self, clock: Clock) -> DailyActivitySnapshot {
        self.daily_activity.snapshot(clock)
    }

    pub fn poll(&mut self, clock: Clock) -> Result<usize, Error> {
        self.poll_with_session(clock, 0, Session::Unknown)
    }

    /// Drive the normal collection loop with fresh trusted session state and
    /// a monotonic millisecond clock. The legacy poll path has no session proof.
    pub fn poll_with_session(
        &mut self,
        clock: Clock,
        monotonic_ms: i64,
        session: Session,
    ) -> Result<usize, Error> {
        self.poll_with_optional_coarse_signals(clock, monotonic_ms, session, None)
    }

    /// Drive the resident poll with this tick's already-collected connectivity
    /// and power readings. The trusted host gates those collectors individually.
    /// No collector is called here for either reading.
    pub fn poll_with_coarse_signals(
        &mut self,
        clock: Clock,
        monotonic_ms: i64,
        session: Session,
        signals: desktop::SituationSignals,
    ) -> Result<usize, Error> {
        self.poll_with_optional_coarse_signals(clock, monotonic_ms, session, Some(signals))
    }

    fn poll_with_optional_coarse_signals(
        &mut self,
        clock: Clock,
        monotonic_ms: i64,
        session: Session,
        signals: Option<desktop::SituationSignals>,
    ) -> Result<usize, Error> {
        self.apply(clock, Command::Tick);
        if self.policy.state() != State::Running {
            return Ok(0);
        }
        let (mut inserted, decision) = self.poll_desktop(clock, monotonic_ms, session, signals)?;
        let stamp = self.generations.capture();
        for (name, facts) in self.agent.registry.collect_batches(clock.unix_ms) {
            self.generations.check(&stamp)?;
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
        let outcome = match decision {
            Some(SituationDecision::Escalate) => Some(PollOutcome::Escalated),
            // Watch is a judged round that did not escalate.
            Some(SituationDecision::Quiet | SituationDecision::Watch) => Some(PollOutcome::Quiet),
            Some(SituationDecision::Unjudged) | None => None,
        };
        if let Some(outcome) = outcome {
            self.daily_activity
                .record(clock, monotonic_ms, outcome, &mut self.audit);
        }
        Ok(inserted)
    }

    /// The trusted host supplies a fresh session, never a tool argument.
    /// Audit even denied attempts. An unlocked pause or quiet interval permits
    /// health inspection only, without polling, resuming or draining anything.
    pub fn audited_status(
        &mut self,
        clock: Clock,
        session: Session,
    ) -> Result<ResidentStatus, Error> {
        self.apply(clock, Command::Tick);
        self.agent
            .provider()
            .read(
                "resident_status",
                || Ok(clock.unix_ms),
                |_, _| {
                    if session != Session::Unlocked
                        || self.policy.recovery().is_some()
                        || !matches!(self.policy.state(), State::Running | State::Paused(_))
                    {
                        return Err(Error::Rejected);
                    }
                    Ok(ResidentStatus::Available)
                },
            )
            .ok_or(Error::Unavailable)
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
    pub(crate) fn test_agent(&self) -> &Agent {
        &self.agent
    }

    #[cfg(test)]
    pub(crate) fn install_test_store(&mut self, store: Store) {
        let mut state = self.agent.state().unwrap();
        self.pending.close(&mut state.store);
        state.store = store;
    }

    /// Read the current disclosure scope for a local preview without opening an Ask.
    pub fn preview_ask(&self, session: Session) -> Result<TaintSet, Error> {
        let taint = self.agent.state()?.sensitive.clone();
        if session != Session::Unlocked
            || self.policy.state() != State::Running
            || taint.is_lockdown()
        {
            return Err(Error::Rejected);
        }
        Ok(taint)
    }

    /// Begin an explicit Ask: only while Running with an unlocked session.
    /// `context.epoch` is supplied by the trusted OS adapter and must bump
    /// on every lock/unlock transition; the ticket binds it, the live taint
    /// epoch, the generation stamp and a single-use controller slot.
    /// `finish_ask` re-checks all of them before an answer may be
    /// delivered. Denials leave a rate-limited audit row.
    pub fn begin_ask(&mut self, clock: Clock, context: SessionContext) -> Result<AskTicket, Error> {
        self.apply(clock, Command::Tick);
        if self
            .ask_active
            .is_some_and(|(_, issued)| clock.unix_ms.saturating_sub(issued) > ASK_TICKET_TTL_MS)
        {
            self.ask_active = None;
        }
        let taint = self.agent.state()?.sensitive.clone();
        if context.session != Session::Unlocked
            || self.policy.state() != State::Running
            || self.ask_active.is_some()
            || taint.is_lockdown()
        {
            self.audit_ask_denial(clock);
            return Err(Error::Rejected);
        }
        let id = self.ask_next_id;
        self.ask_next_id = self.ask_next_id.wrapping_add(1).max(1);
        self.ask_active = Some((id, clock.unix_ms));
        Ok(AskTicket {
            stamp: self.generations.capture(),
            taint,
            id,
            scope: self.ask_scope(context),
            issued_at_ms: clock.unix_ms,
        })
    }

    fn ask_scope(&self, context: SessionContext) -> AskScope {
        AskScope {
            controller: Arc::clone(&self.ask_controller),
            epoch: Arc::clone(&self.ask_epoch),
            session_epoch: context.epoch,
        }
    }

    /// Revalidate an active Ask before handing another local record to its backend.
    pub fn recheck_ask(&self, clock: Clock, context: SessionContext, ticket: &AskTicket) -> bool {
        self.policy.state() == State::Running
            && context.session == Session::Unlocked
            && ticket.scope == self.ask_scope(context)
            && self.ask_active.is_some_and(|(id, _)| id == ticket.id)
            && clock.unix_ms.saturating_sub(ticket.issued_at_ms) <= ASK_TICKET_TTL_MS
            && self.generations.current(&ticket.stamp)
    }

    fn audit_ask_denial(&mut self, clock: Clock) {
        let due = self
            .ask_last_denial_audit_ms
            .is_none_or(|last| clock.unix_ms.saturating_sub(last) >= ASK_DENIAL_AUDIT_INTERVAL_MS);
        if !due {
            return;
        }
        self.ask_last_denial_audit_ms = Some(clock.unix_ms);
        // Best-effort: a broken ledger must not turn a denial into an
        // admission, and the caller still sees Rejected either way.
        if let Ok(mut state) = self.agent.state() {
            let _ = state.store.append_audit(
                clock.unix_ms,
                "agent",
                "ask_unavailable",
                "local_mind",
                serde_json::Value::Null,
            );
        }
    }

    /// Record the Ask outcome in the hash-chained Store audit (payload-free:
    /// outcome in the action tag, null detail) and re-validate admission:
    /// still Running, still unlocked in the same session epoch, taint and
    /// generation unchanged, ticket is the controller's active single-use
    /// slot and unexpired. Err means the answer must be withheld,
    /// including on audit failure.
    pub fn finish_ask(
        &mut self,
        clock: Clock,
        context: SessionContext,
        ticket: AskTicket,
        outcome: &'static str,
    ) -> Result<(), Error> {
        self.apply(clock, Command::Tick);
        let admitted = self.recheck_ask(clock, context, &ticket);
        if self.ask_active.is_some_and(|(id, _)| id == ticket.id) {
            self.ask_active = None;
        }
        let action = match (admitted, outcome) {
            (false, _) => "ask_stale",
            (true, "answered") => "ask_answered",
            (true, "denied") => "ask_denied",
            (true, "busy") => "ask_busy",
            (true, "timed_out") => "ask_timed_out",
            (true, _) => "ask_unavailable",
        };
        self.agent.state()?.store.append_audit(
            clock.unix_ms,
            "agent",
            action,
            "local_mind",
            serde_json::Value::Null,
        )?;
        if admitted {
            Ok(())
        } else {
            Err(Error::Rejected)
        }
    }

    pub fn verify_audit(&self) -> Result<usize, Error> {
        self.agent.verify_audit()
    }

    /// Verify the chain and require null detail on every resident audit row.
    pub fn verify_empty_audit_details(&self) -> Result<usize, Error> {
        Ok(self.agent.state()?.store.verify_empty_audit_details()?)
    }

    /// The trusted adapter must independently authorize scope and permissions.
    /// A proposed task or an enabled integration alone confers no authority.
    pub fn dispatch_limb<T>(
        &mut self,
        clock: Clock,
        session: Session,
        task: &cyberspine_cognition::LimbTask,
        dispatch: impl FnOnce(&cyberspine_cognition::LimbTask) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.apply(clock, Command::Tick);
        if !self.settings.limbs_enabled()
            || self.policy.job_admission(session) != cyberspine_resident::JobAdmission::Open
        {
            return Err(Error::Rejected);
        }
        task.validate().map_err(Error::Cognition)?;
        let stamp = self.generations.capture();
        let result = dispatch(task);
        self.generations.check(&stamp)?;
        result
    }

    pub fn tick(
        &mut self,
        clock: Clock,
        mind: &mut (impl LocalMind + Metered),
        brain: &mut dyn TopBrain,
    ) -> Result<Option<Step>, Error> {
        let Some(caps) = self.policy.reserve_inference(clock) else {
            return Ok(None);
        };
        let brain = self.settings.top_brain_enabled().then_some(brain);
        let stamp = self.generations.capture();
        let current = || self.generations.current(&stamp);
        let result = self.agent.tick_authorized(
            clock.unix_ms,
            &mut mind::Limited(mind, caps, &current),
            brain,
            &current,
        );
        self.generations.check(&stamp)?;
        result.map(Some)
    }
}
