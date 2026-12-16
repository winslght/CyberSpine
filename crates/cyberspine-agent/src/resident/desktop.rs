//! Opt-in desktop collection on the resident's synchronous poll path.
use super::{
    AuditSink, BEIJING_OFFSET_MINUTES, Clock, Error, Fact, ResidentController, SensorDescriptor,
    Session, SourceId, State,
};
mod perception;

use crate::memory::Memory;
use cyberspine_cognition::wake_gate::{
    Activity, CoalescedCount, CoarseContext, DesktopSignals, SessionLock, WakeDecision,
    WakeExplanation, WakeGate, WakeRequest,
    situation::{EscalationDraft, SituationAssessment, SituationDecision},
};
pub use cyberspine_cognition::wake_gate::{Connectivity, Power};
use cyberspine_core::{Availability, PrivacyLevel};
use cyberspine_policy::ACTION_OPEN_WORKSPACE;
use cyberspine_resident::JobAdmission;
use cyberspine_sensing::activity::WorkSessionEvent;
pub use cyberspine_sensing::activity::{DailyFocusSummary, DurationBucket, InterruptionBucket};
use cyberspine_sensing::desktop::DesktopAdapter;
use cyberspine_sensing::desktop::{FOREGROUND_APP, FOREGROUND_SOURCE, IDLE_SOURCE, IDLE_STATE};
pub use cyberspine_sensing::desktop::{PollSelection, PollSource, PollUnavailable};
#[cfg(windows)]
pub use cyberspine_sensing::desktop::{WindowsPollSource, session_locked};
use cyberspine_store::Retention;
pub use perception::SituationSignals;
use perception::{DraftState, Perception};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
const LIVE_MS: i64 = 5_000;
const RETENTION_INTERVAL_MS: i64 = 60_000;
const ESCALATION_CAPACITY: usize = 16;

/// Coarse elapsed time since the desktop collector last completed a poll.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PerceptionTickAge {
    UnderOneSecond,
    OneToUnderFiveSeconds,
    FiveSecondsOrMore,
}

impl PerceptionTickAge {
    /// The last poll has reached the desktop telemetry expiry threshold.
    pub const fn is_stale(self) -> bool {
        matches!(self, Self::FiveSecondsOrMore)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopStatus {
    /// The last situation judgement from the idle-enabled poll, if one ran.
    pub situation: Option<SituationAssessment>,
    latest_draft: DraftState,
    pub wake_decision: Option<WakeReason>,
    /// The last gate decision, or the fixed fallback before the first decision.
    /// Read its stable code with `reason().code()` and display text with `line()`.
    pub wake_explanation: WakeExplanation,
    pub pending_escalations: usize,
    /// The most recently issued sequence, including after a drain or clear.
    pub last_escalation_sequence: Option<u64>,
    /// Lifetime count of escalation polls after the first in a quiet-to-escalate run.
    pub suppressed_escalation_polls: u64,
    /// Lifetime count of pending intents discarded on pause, stop, lock or unknown session.
    pub cleared_escalations: u64,
    /// Lifetime count of oldest intents evicted when the outbox was full.
    pub dropped_escalations: u64,
}

impl Default for DesktopStatus {
    fn default() -> Self {
        Self {
            situation: None,
            latest_draft: DraftState::Unknown,
            wake_decision: None,
            wake_explanation: fallback_wake_explanation(),
            pending_escalations: 0,
            last_escalation_sequence: None,
            suppressed_escalation_polls: 0,
            cleared_escalations: 0,
            dropped_escalations: 0,
        }
    }
}

impl DesktopStatus {
    /// Read the retained advisory draft with its age at the time of the read.
    /// Pass the current clock even when no new desktop poll has run.
    pub fn latest_escalation_draft(&self, clock: Clock) -> Option<ResidentEscalationDraft> {
        self.latest_draft.current(clock)
    }

    /// Read only the availability bucket at the supplied current clock.
    pub fn escalation_draft_availability(&self, clock: Clock) -> EscalationDraftAvailability {
        self.latest_draft.availability(clock)
    }
}

/// Coarse result of reading the resident's in-memory advisory draft state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscalationDraftAvailability {
    /// The resident has a draft within its retention limits.
    Present,
    /// The draft holder is empty.
    None,
    /// The draft reached a retention deadline.
    Expired,
    /// An attempted status read failed.
    Unreadable,
    /// There is no draft holder or the clock cannot establish retention.
    Unknown,
}

impl EscalationDraftAvailability {
    /// Classify a fallible status read, such as acquiring the resident's host lock.
    /// An error means the status read failed. Its details are discarded.
    pub fn from_status_read<E>(read: Result<DesktopStatus, E>, clock: Clock) -> Self {
        match read {
            Ok(status) => status.escalation_draft_availability(clock),
            Err(_) => Self::Unreadable,
        }
    }
}

/// Local advisory data generated on a situation escalation edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResidentEscalationDraft {
    pub advice: EscalationDraft,
    /// The emission tick in whole monotonic seconds.
    pub tick_seconds: i64,
    /// Age calculated when the resident status is read.
    pub age: EscalationDraftAge,
}

/// Elapsed time since the draft was generated, independent of the episode duration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscalationDraftAge {
    UnderOneMinute,
    OneToUnderTenMinutes,
    TenMinutesOrMore,
}

fn fallback_wake_explanation() -> WakeExplanation {
    WakeExplanation::from_code("unknown", CoalescedCount::None)
}

/// An in-memory wake signal for a trusted resident consumer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EscalationIntent {
    pub sequence: u64,
    pub reason: WakeReason,
    pub resident_state: State,
}

/// The latest in-memory decision contains only this fixed reason code.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WakeReason {
    NoWake,
    IdleUnknown,
    Suppressed,
    ResidentInactive,
    SessionLocked,
    SessionUnknown,
    ActiveForeground,
    Coalesced,
}

impl WakeReason {
    pub fn decision(self) -> &'static str {
        if self.is_escalation() {
            "escalate"
        } else {
            "quiet"
        }
    }

    fn is_escalation(self) -> bool {
        matches!(self, Self::ActiveForeground | Self::Coalesced)
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::NoWake => "no_wake",
            Self::IdleUnknown => "idle_unknown",
            Self::Suppressed => "suppressed",
            Self::ResidentInactive => "resident_inactive",
            Self::SessionLocked => "session_locked",
            Self::SessionUnknown => "session_unknown",
            Self::ActiveForeground => "active_foreground",
            Self::Coalesced => "coalesced",
        }
    }
}

#[derive(Default)]
struct EscalationOutbox {
    pending: VecDeque<EscalationIntent>,
    escalating: bool,
    last_sequence: Option<u64>,
    suppressed: u64,
    cleared: u64,
    dropped: u64,
}

impl EscalationOutbox {
    // Called after a batch collected while the resident is running and unlocked.
    fn observe(&mut self, reason: WakeReason) {
        let was_escalating = self.escalating;
        self.escalating = reason.is_escalation();
        if !self.escalating {
            return;
        }
        if was_escalating {
            self.suppressed = self.suppressed.saturating_add(1);
            return;
        }
        // Refuse new edges if sequence space is exhausted. Never reuse a sequence.
        let Some(sequence) = self.last_sequence.unwrap_or(0).checked_add(1) else {
            return;
        };
        // Keep the newest 16 edges. Draining preserves their sequence order.
        if self.pending.len() == ESCALATION_CAPACITY {
            self.pending.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.pending.push_back(EscalationIntent {
            sequence,
            reason,
            resident_state: State::Running,
        });
        self.last_sequence = Some(sequence);
    }

    fn fail_quiet(&mut self) {
        self.cleared = self.cleared.saturating_add(self.pending.len() as u64);
        self.pending.clear();
        self.escalating = false;
    }
}

// Preserve the adapter's existing idle buckets for wake scheduling. Keep only
// the long-idle bit from the same idle reading for situation judgement.
struct DesktopSource {
    inner: Box<dyn PollSource + Send>,
    long_idle: Arc<AtomicBool>,
}

impl PollSource for DesktopSource {
    fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
        self.inner.foreground_app()
    }

    fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
        let reading = self.inner.idle_seconds();
        self.long_idle.store(
            reading.is_ok_and(|seconds| {
                matches!(
                    Activity::idle_for(Duration::from_secs(seconds.into())),
                    Activity::Idle { long: true }
                )
            }),
            Ordering::Relaxed,
        );
        reading
    }
}

pub(super) struct Desktop {
    adapter: DesktopAdapter<DesktopSource>,
    long_idle: Arc<AtomicBool>,
    perception: Perception,
    last_poll: Option<(i64, i64)>,
    rebase_foreground: bool,
    last_retention_ms: i64,
    wake_gate: WakeGate,
    idle_sample: Option<Fact>,
    wake_decision: Option<WakeReason>,
    wake_explanation: WakeExplanation,
    outbox: EscalationOutbox,
}

impl Desktop {
    fn clear_observations(&mut self) {
        self.adapter.clear_unselected(PollSelection::default());
        self.idle_sample = None;
        self.long_idle.store(false, Ordering::Relaxed);
        self.reset_wake();
    }

    pub(super) fn fail_quiet(&mut self) {
        self.clear_observations();
        self.outbox.fail_quiet();
    }

    pub(super) fn interrupt_run(&mut self) -> Option<WorkSessionEvent> {
        self.fail_quiet();
        self.last_poll = None;
        self.rebase_foreground = true;
        self.wake_explanation = fallback_wake_explanation();
        self.interrupt_perception()
    }

    pub(super) fn interrupt_perception(&mut self) -> Option<WorkSessionEvent> {
        self.perception.interrupt()
    }

    fn activity(&self) -> Activity {
        let bucket = self
            .idle_sample
            .as_ref()
            .filter(|fact| fact.availability == Availability::Observed)
            .and_then(|fact| fact.payload.get("bucket"))
            .and_then(|bucket| bucket.as_str());
        match bucket {
            Some("active") => Activity::Active,
            Some("idle" | "away") => Activity::Idle {
                long: self.long_idle.load(Ordering::Relaxed),
            },
            _ => Activity::Unknown,
        }
    }

    fn reset_wake(&mut self) {
        self.wake_gate = WakeGate::default();
        self.wake_decision = None;
    }

    fn decide_wake(&mut self, clock: Clock, monotonic_ms: i64, foreground: Option<&Fact>) {
        let signals =
            DesktopSignals::from_facts(clock.unix_ms, self.idle_sample.as_ref(), foreground);
        // This poll supplies observations. It has no scheduled or urgent request.
        let (decision, explanation) =
            self.wake_gate
                .step_explained(monotonic_ms, signals, WakeRequest::None);
        let reason = match decision {
            WakeDecision::Legacy => WakeReason::IdleUnknown,
            WakeDecision::Quiet => WakeReason::NoWake,
            WakeDecision::Suppressed => WakeReason::Suppressed,
            WakeDecision::Reevaluate { coalesced: 0 } => WakeReason::ActiveForeground,
            WakeDecision::Reevaluate { .. } => WakeReason::Coalesced,
        };
        self.wake_decision = Some(reason);
        self.wake_explanation = explanation;
        self.outbox.observe(reason);
    }
}

impl<A: AuditSink> ResidentController<A> {
    /// The local composition root supplies explicit per-capability launch
    /// consent for a fresh in-memory resident. Runtime widening still needs a
    /// settings witness.
    pub fn start_with_desktop(
        clock: Clock,
        audit: A,
        source: impl PollSource + Send + 'static,
        consent: PollSelection,
    ) -> Result<Self, Error> {
        let mut host = Self::new(clock, None, Duration::ZERO, audit)?;
        host.start(clock);
        if host.policy.state() != State::Running {
            return Err(Error::Rejected);
        }
        for (id, name, kind, field, privacy) in [
            (
                SourceId::ForegroundApp,
                FOREGROUND_SOURCE,
                FOREGROUND_APP,
                "app",
                PrivacyLevel::Sensitive,
            ),
            (
                SourceId::IdleTime,
                IDLE_SOURCE,
                IDLE_STATE,
                "bucket",
                PrivacyLevel::Internal,
            ),
        ] {
            host.agent.register_descriptor(
                SensorDescriptor {
                    id: name.into(),
                    display_name: kind.into(),
                    capabilities: vec![kind.into()],
                    collected_fields: vec![field.into()],
                    never_collected_fields: vec![],
                    privacy,
                    event_driven: false,
                },
                false,
            )?;
            host.bindings.insert(id, name.into());
        }
        let long_idle = Arc::new(AtomicBool::default());
        let source = DesktopSource {
            inner: Box::new(source),
            long_idle: Arc::clone(&long_idle),
        };
        host.desktop = Some(Desktop {
            long_idle,
            perception: Perception::with_focus_day_boundary_offset(BEIJING_OFFSET_MINUTES),
            adapter: DesktopAdapter::new(source, POLL_INTERVAL.as_millis() as i64, 30, 120)
                .map_err(|_| Error::Unavailable)?,
            last_poll: None,
            rebase_foreground: false,
            last_retention_ms: clock.unix_ms,
            wake_gate: WakeGate::default(),
            idle_sample: None,
            wake_decision: None,
            wake_explanation: fallback_wake_explanation(),
            outbox: EscalationOutbox::default(),
        });
        if consent.foreground || consent.idle {
            let next = host
                .settings
                .import(
                    &host
                        .settings
                        .export()
                        .replace(
                            "foreground_app=false",
                            &format!("foreground_app={}", consent.foreground),
                        )
                        .replace("idle_time=false", &format!("idle_time={}", consent.idle)),
                    super::Consent::Explicit,
                )
                .map_err(|_| Error::Rejected)?;
            let revision = host.agent.state()?.store.settings_revision()?;
            host.commit_widening(clock, next, revision)?;
        }
        Ok(host)
    }

    /// Apply the local host's foreground plugin control. This uses the same
    /// policy publication and revocation path as the original desktop settings.
    pub fn set_foreground_plugin(&mut self, clock: Clock, enabled: bool) -> Result<(), Error> {
        if self.desktop.is_none() {
            return Err(Error::Unavailable);
        }
        if self.policy.enabled(SourceId::ForegroundApp) == enabled {
            return Ok(());
        }
        let next = self
            .settings
            .import(
                &self.settings.export().replace(
                    if enabled {
                        "foreground_app=false"
                    } else {
                        "foreground_app=true"
                    },
                    if enabled {
                        "foreground_app=true"
                    } else {
                        "foreground_app=false"
                    },
                ),
                super::Consent::Explicit,
            )
            .map_err(|_| Error::Rejected)?;
        if enabled {
            if self.policy.recovery().is_some()
                || !matches!(self.policy.state(), State::Running | State::Paused(_))
                || !clock.valid_offset()
                || self
                    .policy
                    .high_water_ms()
                    .is_some_and(|at| clock.unix_ms < at)
            {
                return Err(Error::Rejected);
            }
            let revision = self.agent.state()?.store.settings_revision()?;
            self.commit_widening(clock, next, revision)
        } else {
            self.apply_settings(clock, next, None)
        }
    }

    /// Read the perception heartbeat with the same monotonic clock as the poll
    /// loop. None means no desktop poll has completed or the clock regressed.
    /// A recent poll may still have yielded unavailable readings.
    pub fn perception_tick_age(&self, monotonic_ms: i64) -> Option<PerceptionTickAge> {
        let (last_tick, _) = self.desktop.as_ref()?.last_poll?;
        let age = monotonic_ms.saturating_sub(last_tick);
        if age < 0 {
            return None;
        }
        Some(match age {
            0..1_000 => PerceptionTickAge::UnderOneSecond,
            1_000..LIVE_MS => PerceptionTickAge::OneToUnderFiveSeconds,
            _ => PerceptionTickAge::FiveSecondsOrMore,
        })
    }

    /// Whether this tick completed the sampler, even if it yielded no app.
    pub fn desktop_polled_at(&self, tick: i64) -> bool {
        self.desktop
            .as_ref()
            .and_then(|desktop| desktop.last_poll)
            .is_some_and(|(last_tick, _)| last_tick == tick)
    }

    /// Read the basename from this exact admitted desktop poll.
    pub fn foreground_at(&self, tick: i64) -> Option<&str> {
        let desktop = self.desktop.as_ref()?;
        if !self.policy.may_collect(SourceId::ForegroundApp) || desktop.last_poll?.0 != tick {
            return None;
        }
        desktop.adapter.foreground_sample()
    }

    /// Local status for the trusted desktop host.
    pub fn desktop_status(&self) -> DesktopStatus {
        let Some(desktop) = &self.desktop else {
            return DesktopStatus::default();
        };
        let enabled =
            self.policy.enabled(SourceId::ForegroundApp) || self.policy.enabled(SourceId::IdleTime);
        let wake_decision = if enabled && self.policy.state() != State::Running {
            Some(WakeReason::ResidentInactive)
        } else {
            desktop.wake_decision
        };
        DesktopStatus {
            situation: desktop.perception.situation,
            latest_draft: desktop.perception.latest_draft,
            wake_decision,
            wake_explanation: desktop.wake_explanation,
            pending_escalations: desktop.outbox.pending.len(),
            last_escalation_sequence: desktop.outbox.last_sequence,
            suppressed_escalation_polls: desktop.outbox.suppressed,
            cleared_escalations: desktop.outbox.cleared,
            dropped_escalations: desktop.outbox.dropped,
        }
    }

    /// Coarse lower bounds for the current Beijing calendar day (UTC+08:00). Coverage
    /// starts at the first known sample and ends at a break or stale poll.
    /// Reading adds no credit, and days with no known samples return NoData.
    pub fn daily_focus(&self, clock: Clock) -> DailyFocusSummary {
        self.desktop
            .as_ref()
            .map_or(DailyFocusSummary::NoData, |desktop| {
                desktop.perception.daily_focus(clock)
            })
    }

    /// Removes all pending intents in ascending sequence order. This leaves the
    /// current edge and all counters intact. The outbox also drops its oldest
    /// entry on overflow and clears on pause, stop, lock or unknown session.
    pub fn drain_escalation_intents(&mut self) -> Vec<EscalationIntent> {
        self.desktop.as_mut().map_or_else(Vec::new, |desktop| {
            desktop.outbox.pending.drain(..).collect()
        })
    }

    /// Consume the active foreground rule's edge immediately after a poll.
    /// The wake gate requires both a foreground change and active idle state.
    pub fn take_active_foreground_review(&mut self, session: Session) -> Result<bool, Error> {
        self.take_foreground_review(session, false)
    }

    /// Take the edge for a judgement whose explicit launch approval is still pending.
    pub fn take_approved_foreground_judgement(&mut self, session: Session) -> Result<bool, Error> {
        self.take_foreground_review(session, true)
    }

    fn take_foreground_review(
        &mut self,
        session: Session,
        approved_judgement: bool,
    ) -> Result<bool, Error> {
        Ok(!self.drain_escalation_intents().is_empty()
            && self.permits_workspace_review(session, approved_judgement)?)
    }

    /// Apply the ordinary workspace suggestion policy to a judgement made
    /// from recorded activity, without requiring the generic wake edge.
    pub fn permits_recorded_workspace_review(&mut self, session: Session) -> Result<bool, Error> {
        self.permits_workspace_review(session, false)
    }

    fn permits_workspace_review(
        &mut self,
        session: Session,
        approved_judgement: bool,
    ) -> Result<bool, Error> {
        let selection = self.desktop_selection();
        let now = self
            .desktop
            .as_ref()
            .and_then(|desktop| desktop.last_poll.map(|(_, wall)| wall));
        let admission = self.policy.job_admission(session);
        Ok((admission == JobAdmission::Open
            || (approved_judgement && admission == JobAdmission::Quiet))
            && selection.foreground
            && selection.idle
            && !self.agent.state()?.sensitive.is_lockdown()
            && now.is_some_and(|now| {
                self.agent
                    .cognition
                    .allows_proposal(ACTION_OPEN_WORKSPACE, now)
            }))
    }

    pub(super) fn is_desktop_source(&self, id: SourceId) -> bool {
        self.desktop.is_some() && matches!(id, SourceId::ForegroundApp | SourceId::IdleTime)
    }

    fn desktop_selection(&self) -> PollSelection {
        PollSelection {
            foreground: self.policy.may_collect(SourceId::ForegroundApp),
            idle: self.policy.may_collect(SourceId::IdleTime),
        }
    }

    pub(super) fn clear_disabled_desktop(&mut self, clock: Clock, memory: &mut Memory) {
        let selection = self.desktop_selection();
        if let Some(desktop) = &mut self.desktop {
            if !self.policy.enabled(SourceId::IdleTime) {
                desktop.perception.disable();
            }
            // Publishing settings can also pause the resident on a clock fault.
            if self.policy.state() != State::Running {
                desktop.fail_quiet();
                if let Some(event) = desktop.interrupt_perception() {
                    let at = self.policy.high_water_ms().unwrap_or(clock.unix_ms);
                    memory.record_work_session(at, event);
                }
                return;
            }
            desktop.adapter.clear_unselected(selection);
            if !selection.foreground {
                desktop.rebase_foreground = true;
            }
            if !selection.idle {
                desktop.idle_sample = None;
                desktop.long_idle.store(false, Ordering::Relaxed);
            }
            if !selection.idle || !selection.foreground {
                desktop.reset_wake();
            }
        }
    }

    pub(super) fn poll_desktop(
        &mut self,
        clock: Clock,
        monotonic_ms: i64,
        session: Session,
        signals: Option<SituationSignals>,
    ) -> Result<(usize, Option<SituationDecision>), Error> {
        let selection = self.desktop_selection();
        let Some(desktop) = &mut self.desktop else {
            return Ok((0, None));
        };
        let selected = selection.foreground || selection.idle;
        let blocked = session != Session::Unlocked || !selected;
        if blocked {
            if session == Session::Unlocked {
                desktop.clear_observations();
            } else {
                desktop.fail_quiet();
            }
            if selected {
                desktop.wake_decision = match session {
                    Session::Locked => Some(WakeReason::SessionLocked),
                    Session::Unknown => Some(WakeReason::SessionUnknown),
                    Session::Unlocked => None,
                };
            }
            if selection.idle {
                let session_lock = match session {
                    Session::Locked => SessionLock::Locked,
                    _ => SessionLock::Unknown,
                };
                let (_, event) = desktop.perception.observe(
                    monotonic_ms,
                    clock,
                    CoarseContext {
                        session_lock,
                        ..CoarseContext::default()
                    },
                    false,
                    false,
                );
                if let Some(event) = event {
                    self.agent
                        .state()?
                        .memory
                        .record_work_session(clock.unix_ms, event);
                }
            }
        }
        if desktop.last_poll.is_some()
            && clock.unix_ms.saturating_sub(desktop.last_retention_ms) >= RETENTION_INTERVAL_MS
        {
            self.agent
                .state()?
                .store
                .retain(clock.unix_ms, Retention::default())?;
            desktop.last_retention_ms = clock.unix_ms;
        }
        if blocked {
            return Ok((0, None));
        }
        if let Some((previous_tick, previous_wall)) = desktop.last_poll {
            let elapsed = monotonic_ms.saturating_sub(previous_tick);
            if elapsed < 0 {
                desktop.fail_quiet();
                let event = desktop.interrupt_perception();
                self.record_work_session(clock, event)?;
                return Ok((0, None));
            }
            if elapsed < POLL_INTERVAL.as_millis() as i64 {
                return Ok((0, None));
            }
            if elapsed >= LIVE_MS || clock.unix_ms.saturating_sub(previous_wall) >= LIVE_MS {
                // A long gap or forward wall-clock jump can expire a pending sample.
                desktop.clear_observations();
            }
        }
        let batch = desktop.adapter.poll(monotonic_ms, clock.unix_ms, selection);
        let Ok(batch) = batch else {
            desktop.clear_observations();
            let event = desktop.interrupt_perception();
            self.record_work_session(clock, event)?;
            return Err(Error::Unavailable);
        };
        desktop.last_poll = Some((monotonic_ms, clock.unix_ms));
        let mut inserted = 0;
        let mut idle = None;
        let mut foreground = None;
        for mut fact in batch {
            let id = match fact.source.as_str() {
                FOREGROUND_SOURCE => SourceId::ForegroundApp,
                IDLE_SOURCE => SourceId::IdleTime,
                _ => return Err(Error::Rejected),
            };
            // Idle transitions describe the sampler's state across uninterrupted
            // polls. Keep the original sample separate from the ledger's TTL.
            let idle_sample = (id == SourceId::IdleTime).then(|| fact.clone());
            fact.valid_until_ms = fact.observed_at_ms.checked_add(LIVE_MS);
            match self.ingest(clock, Some(id), &fact) {
                Ok(true) => {
                    inserted += 1;
                    match id {
                        SourceId::IdleTime => idle = idle_sample,
                        _ => foreground = Some(fact),
                    }
                }
                Ok(false) => {}
                Err(error) => {
                    if let Some(desktop) = &mut self.desktop {
                        desktop.clear_observations();
                        let event = desktop.interrupt_perception();
                        self.record_work_session(clock, event)?;
                    }
                    return Err(error);
                }
            }
        }
        let mut decision = None;
        if let Some(desktop) = &mut self.desktop {
            if idle.is_some() {
                desktop.idle_sample = idle;
            }
            // The first observed app after a break anchors comparisons.
            if desktop.rebase_foreground
                && foreground
                    .as_ref()
                    .is_some_and(|fact| fact.availability == Availability::Observed)
            {
                desktop.rebase_foreground = false;
                foreground = None;
            }
            // Empty polls advance dwell without replaying a foreground change.
            desktop.decide_wake(clock, monotonic_ms, foreground.as_ref());
            if selection.idle {
                // A successful selected poll samples idle even when the adapter
                // emits no transition. Do not use this baseline between polls.
                let readings = signals.unwrap_or_default();
                let context = CoarseContext {
                    activity: desktop.activity(),
                    session_lock: SessionLock::Unlocked,
                    connectivity: readings.connectivity,
                    power: readings.power,
                };
                let cooldown = context.connectivity == Connectivity::Offline
                    && !self
                        .agent
                        .cognition
                        .allows_proposal(ACTION_OPEN_WORKSPACE, clock.unix_ms);
                let (assessment, event) = desktop.perception.observe(
                    monotonic_ms,
                    clock,
                    context,
                    signals.is_some(),
                    cooldown,
                );
                self.record_work_session(clock, event)?;
                decision = Some(assessment.decision);
            }
        }
        Ok((inserted, decision))
    }

    fn record_work_session(
        &self,
        clock: Clock,
        event: Option<WorkSessionEvent>,
    ) -> Result<(), Error> {
        if let Some(event) = event {
            self.agent
                .state()?
                .memory
                .record_work_session(clock.unix_ms, event);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        perception::{DRAFT_MAX_AGE_MS, DRAFT_RECOVERY_GRACE_MS},
        *,
    };
    use crate::{
        memory::Evidence,
        resident::{Pause, synthetic::CLOCK},
    };
    use cyberspine_cognition::wake_gate::situation::{
        SituationDecision::*, SituationReason::*, SustainedDuration::*,
    };
    use cyberspine_resident::daily_activity::{
        DailyActivityCounts,
        DailyActivitySnapshot::{self, *},
    };
    use cyberspine_store::SummaryCategory;

    #[derive(Default)]
    struct Samples {
        apps: VecDeque<&'static str>,
        idle: VecDeque<u32>,
    }

    impl PollSource for Samples {
        fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
            Ok(self
                .apps
                .pop_front()
                .expect("unexpected foreground poll")
                .into())
        }

        fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
            Ok(self.idle.pop_front().expect("unexpected idle poll"))
        }
    }

    fn at(ms: i64) -> Clock {
        Clock {
            unix_ms: CLOCK.unix_ms + ms,
            ..CLOCK
        }
    }

    fn noon(ms: i64) -> Clock {
        Clock {
            unix_ms: 43_200_000 + ms,
            offset_minutes_east: 0,
        }
    }

    const IDLE_ONLY: PollSelection = PollSelection {
        idle: true,
        foreground: false,
    };
    const OFFLINE: SituationSignals = SituationSignals {
        connectivity: Connectivity::Offline,
        power: Power::Ac,
    };
    const ONLINE: SituationSignals = SituationSignals {
        connectivity: Connectivity::Online,
        ..OFFLINE
    };

    #[test]
    fn daily_activity_counts_completed_situation_decisions_once() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 6].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        assert_eq!(host.daily_activity_snapshot(noon(0)), NoData);
        for (tick, (signals, decision, expected)) in [
            (SituationSignals::default(), Unjudged, NoData),
            (ONLINE, Quiet, activity_counts(1, 1, 0)),
            (OFFLINE, Watch, activity_counts(2, 2, 0)),
            (OFFLINE, Watch, activity_counts(3, 3, 0)),
            (OFFLINE, Escalate, activity_counts(4, 3, 1)),
            (OFFLINE, Watch, activity_counts(5, 4, 1)),
        ]
        .into_iter()
        .enumerate()
        {
            let ms = tick as i64 * 1_000;
            let inserted = host
                .poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, signals)
                .unwrap();
            if tick > 0 {
                assert_eq!(inserted, 0, "no new idle fact at tick {tick}");
            }
            assert_eq!(host.desktop_status().situation.unwrap().decision, decision);
            assert_eq!(host.daily_activity_snapshot(noon(ms)), expected);
        }
    }

    #[test]
    fn daily_activity_skips_throttled_locked_and_paused_polls() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 1].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        host.poll_with_coarse_signals(noon(0), 0, Session::Unlocked, ONLINE)
            .unwrap();
        for (ms, session) in [
            (500, Session::Unlocked),
            (1_000, Session::Locked),
            (2_000, Session::Unknown),
        ] {
            assert_eq!(
                host.poll_with_coarse_signals(noon(ms), ms, session, ONLINE)
                    .unwrap(),
                0
            );
            assert_eq!(
                host.daily_activity_snapshot(noon(ms)),
                activity_counts(1, 1, 0)
            );
        }
        host.pause(noon(3_000), Pause::Sensing);
        assert_eq!(
            host.poll_with_coarse_signals(noon(3_000), 3_000, Session::Unlocked, ONLINE)
                .unwrap(),
            0
        );
        assert_eq!(
            host.daily_activity_snapshot(noon(3_000)),
            activity_counts(1, 1, 0)
        );
    }

    const BEIJING_MIDNIGHT_MS: i64 = 144_000_000;

    fn around_midnight(ms: i64) -> Clock {
        Clock {
            unix_ms: BEIJING_MIDNIGHT_MS + ms,
            offset_minutes_east: 0,
        }
    }

    #[test]
    fn daily_activity_writes_only_judged_snapshots_and_finalizes_across_midnight() {
        use std::sync::{Arc, Mutex};

        let writes = Arc::new(Mutex::new(Vec::new()));
        let sink_writes = Arc::clone(&writes);
        let mut host = ResidentController::start_with_desktop(
            around_midnight(-66_000),
            vec![],
            Samples {
                idle: [0; 7].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap()
        .with_daily_activity_sink(Some(move |day, at, quiet, escalated| {
            sink_writes
                .lock()
                .unwrap()
                .push((day, at, quiet, escalated));
            Ok::<_, ()>(())
        }));
        let check_poll = |host: &mut ResidentController<Vec<_>>, ms, signals| {
            host.poll_with_coarse_signals(
                around_midnight(ms),
                ms + 66_000,
                Session::Unlocked,
                signals,
            )
            .unwrap();
        };
        check_poll(&mut host, -66_000, SituationSignals::default());
        assert!(writes.lock().unwrap().is_empty());
        for (ms, signals) in [
            (-65_000, ONLINE),
            (-64_000, ONLINE),
            (-6_000, SituationSignals::default()),
            (-5_000, ONLINE),
            (-4_000, ONLINE),
        ] {
            check_poll(&mut host, ms, signals);
        }
        let yesterday = 57_600_000;
        let first = (yesterday, 143_935_000, 1, 0);
        let periodic = (yesterday, 143_995_000, 3, 0);
        assert_eq!(*writes.lock().unwrap(), [first, periodic]);

        host.pause(around_midnight(0), Pause::Sensing);
        assert_eq!(host.daily_activity_snapshot(around_midnight(0)), NoData);
        check_poll(&mut host, 0, ONLINE);
        assert_eq!(*writes.lock().unwrap(), [first, periodic]);
        host.resume(around_midnight(0));
        check_poll(&mut host, 0, ONLINE);
        assert_eq!(
            *writes.lock().unwrap(),
            [
                first,
                periodic,
                (yesterday, 143_996_000, 4, 0),
                (144_000_000, 144_000_000, 1, 0),
            ]
        );
    }

    #[test]
    fn daily_activity_write_failures_back_off_across_midnight_and_recover() {
        use std::sync::{Arc, Mutex};

        let attempts = Arc::new(Mutex::new(Vec::new()));
        let sink_attempts = Arc::clone(&attempts);
        let mut host = ResidentController::start_with_desktop(
            around_midnight(-1_000),
            vec![],
            Samples {
                idle: [0; 10].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap()
        .with_daily_activity_sink(Some(move |_day, at, quiet, _escalated| {
            let mut attempts = sink_attempts.lock().unwrap();
            attempts.push((at, quiet));
            if attempts.len() == 3 { Ok(()) } else { Err(()) }
        }));
        for ms in [
            -1_000, 1_000, 2_000, 58_000, 59_000, 118_000, 119_000, 120_000, 178_000, 179_000,
        ] {
            let signals = if matches!(ms, 58_000 | 118_000 | 178_000) {
                SituationSignals::default()
            } else {
                ONLINE
            };
            host.poll_with_coarse_signals(
                around_midnight(ms),
                ms + 1_000,
                Session::Unlocked,
                signals,
            )
            .unwrap();
        }
        assert_eq!(
            *attempts.lock().unwrap(),
            [
                (143_999_000, 1),
                (144_059_000, 3),
                (144_119_000, 4),
                (144_179_000, 6)
            ]
        );
        let failures: Vec<_> = host
            .audit()
            .iter()
            .filter(|entry| entry.action == "daily_counts_write_failed")
            .collect();
        assert_eq!(failures.len(), 2);
        assert!(
            failures
                .iter()
                .all(|entry| entry.subject == "journal" && entry.detail.is_null())
        );
        assert_eq!(
            host.daily_activity_snapshot(around_midnight(179_000)),
            activity_counts(6, 6, 0)
        );
    }

    #[test]
    fn daily_activity_skips_a_round_that_errors_after_the_situation_decision() {
        struct EmptySensor(SensorDescriptor);

        impl crate::resident::Sensor for EmptySensor {
            fn descriptor(&self) -> &SensorDescriptor {
                &self.0
            }

            fn collect(&mut self, _: i64) -> Result<Vec<Fact>, String> {
                Ok(Vec::new())
            }
        }

        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 2].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        host.poll_with_coarse_signals(noon(0), 0, Session::Unlocked, ONLINE)
            .unwrap();

        let path = std::env::temp_dir().join(format!("daily-activity-{}.db", std::process::id()));
        drop(crate::Store::open(&path).unwrap());
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("DROP TABLE current_state")
            .unwrap();
        host.install_test_store(crate::Store::open(&path).unwrap());
        host.agent.registry.register(
            Box::new(EmptySensor(SensorDescriptor {
                id: "test.empty".into(),
                display_name: "Empty test sensor".into(),
                capabilities: vec![],
                collected_fields: vec![],
                never_collected_fields: vec![],
                privacy: PrivacyLevel::Internal,
                event_driven: false,
            })),
            true,
        );

        // The unchanged idle sample requires no ledger write. The later empty
        // batch fails when the resident tries to clear that source's current state.
        assert!(matches!(
            host.poll_with_coarse_signals(noon(1_000), 1_000, Session::Unlocked, OFFLINE),
            Err(Error::Store(_))
        ));
        assert_eq!(host.desktop_status().situation.unwrap().decision, Watch);
        assert_eq!(
            host.daily_activity_snapshot(noon(1_000)),
            activity_counts(1, 1, 0)
        );
        drop(host);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn daily_activity_rolls_over_with_daily_focus_and_keeps_the_counter_cap() {
        let utc = |ms| Clock {
            unix_ms: 57_600_000 + ms,
            offset_minutes_east: 0,
        };
        let mut host = ResidentController::start_with_desktop(
            utc(-1_001),
            vec![],
            Samples {
                idle: [0; 103].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        for ms in [-1_001, -1] {
            host.poll_with_coarse_signals(utc(ms), ms + 1_001, Session::Unlocked, ONLINE)
                .unwrap();
        }
        assert_eq!(
            host.daily_activity_snapshot(utc(-1)),
            activity_counts(2, 2, 0)
        );
        assert_ne!(host.daily_focus(utc(-1)), DailyFocusSummary::NoData);
        assert_eq!(host.daily_activity_snapshot(utc(0)), NoData);
        assert_eq!(host.daily_focus(utc(0)), DailyFocusSummary::NoData);

        for tick in 1..=101 {
            let ms = tick * 1_000 - 1;
            host.poll_with_coarse_signals(utc(ms), ms + 1_001, Session::Unlocked, ONLINE)
                .unwrap();
            if tick == 1 {
                assert_eq!(
                    host.daily_activity_snapshot(utc(ms)),
                    activity_counts(1, 1, 0)
                );
            }
        }
        assert_eq!(
            host.daily_activity_snapshot(utc(101_000)),
            activity_counts(99, 99, 0)
        );
    }

    fn activity_counts(rounds: u8, quiet: u8, escalated: u8) -> DailyActivitySnapshot {
        Observed(DailyActivityCounts {
            rounds,
            quiet,
            escalated,
        })
    }

    #[test]
    fn perception_tick_age_is_unknown_before_collection() {
        let mut host =
            ResidentController::start_with_desktop(noon(0), vec![], Samples::default(), IDLE_ONLY)
                .unwrap();
        assert_eq!(host.perception_tick_age(0), None);
        host.audited_status(noon(1), Session::Unlocked).unwrap();
        host.poll_with_session(noon(2), 2, Session::Locked).unwrap();
        assert_eq!(host.perception_tick_age(2), None);
    }

    #[test]
    fn perception_tick_age_is_fresh_until_the_telemetry_deadline() {
        use PerceptionTickAge::*;

        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        host.poll_with_coarse_signals(noon(1), 1, Session::Unlocked, ONLINE)
            .unwrap();
        assert_eq!(host.perception_tick_age(0), None);
        for (age_ms, expected) in [
            (0, UnderOneSecond),
            (999, UnderOneSecond),
            (1_000, OneToUnderFiveSeconds),
            (LIVE_MS - 1, OneToUnderFiveSeconds),
        ] {
            let age = host.perception_tick_age(1 + age_ms);
            assert_eq!(age, Some(expected));
            assert!(!age.unwrap().is_stale());
        }
    }

    #[test]
    fn perception_tick_age_stays_stale_until_collection_resumes() {
        use PerceptionTickAge::*;

        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 2].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        host.poll_with_session(noon(0), 0, Session::Unlocked)
            .unwrap();
        // A cadence-limited call and a locked poll both skip the collector.
        host.poll_with_session(noon(999), 999, Session::Unlocked)
            .unwrap();
        host.poll_with_session(noon(LIVE_MS), LIVE_MS, Session::Locked)
            .unwrap();
        for now in [LIVE_MS, i64::MAX] {
            let age = host.perception_tick_age(now);
            assert_eq!(age, Some(FiveSecondsOrMore));
            assert!(age.unwrap().is_stale());
        }
        host.poll_with_session(noon(LIVE_MS + 1), LIVE_MS + 1, Session::Unlocked)
            .unwrap();
        assert_eq!(host.perception_tick_age(LIVE_MS + 1), Some(UnderOneSecond));
    }

    #[test]
    fn situation_is_empty_before_coarse_readings_are_supplied() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        host.poll_with_session(noon(0), 0, Session::Unlocked)
            .unwrap();
        assert_eq!(
            host.desktop_status().situation,
            Some(SituationAssessment {
                decision: Unjudged,
                reason: EmptyTelemetry,
            })
        );
    }

    #[test]
    fn unknown_reading_is_unavailable_and_breaks_the_adverse_run() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 4].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        let unavailable = SituationSignals {
            power: Power::Unknown,
            ..OFFLINE
        };
        for (ms, signals, decision, reason) in [
            (0, OFFLINE, Watch, OfflineObserved),
            (1_000, OFFLINE, Watch, OfflineObserved),
            (2_000, unavailable, Unjudged, UnavailableTelemetry),
            (3_000, OFFLINE, Watch, OfflineObserved),
        ] {
            host.poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, signals)
                .unwrap();
            assert_eq!(
                host.desktop_status().situation,
                Some(SituationAssessment { decision, reason })
            );
        }
    }

    #[test]
    fn situation_uses_the_new_sample_at_the_live_deadline() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 4].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        let last = LIVE_MS - 1;
        for (ms, decision, reason) in [
            (0, Watch, OfflineObserved),
            (last, Watch, OfflineObserved),
            (last + LIVE_MS, Watch, OfflineObserved),
            (last + LIVE_MS + 1_000, Watch, OfflineObserved),
        ] {
            host.poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, OFFLINE)
                .unwrap();
            assert_eq!(
                host.desktop_status().situation,
                Some(SituationAssessment { decision, reason })
            );
        }
    }

    #[test]
    fn situation_requires_fresh_recovery_readings_after_a_gap() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 7].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        let gap = 3_000 + LIVE_MS;
        for (ms, signals, decision, reason) in [
            (0, OFFLINE, Watch, OfflineObserved),
            (1_000, OFFLINE, Watch, OfflineObserved),
            (2_000, OFFLINE, Escalate, OfflineSustained),
            (3_000, ONLINE, Watch, Recovering),
            (gap, ONLINE, Watch, Recovering),
            (gap + 1_000, ONLINE, Quiet, ContextClear),
            (gap + 2_000, ONLINE, Quiet, ContextClear),
        ] {
            host.poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, signals)
                .unwrap();
            assert_eq!(
                host.desktop_status().situation,
                Some(SituationAssessment { decision, reason })
            );
            assert_eq!(
                host.desktop_status()
                    .latest_escalation_draft(noon(ms))
                    .is_some(),
                ms >= 2_000
            );
        }
    }

    #[test]
    fn current_coarse_samples_drive_situation_hysteresis() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0, 0, 0, 0, 0, 0, 0, 0, 1_799, 1_800, 0, 0, 0, 0].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        let missing_power = SituationSignals {
            power: Power::Unknown,
            ..OFFLINE
        };
        for (tick, (session, signals, decision, reason)) in [
            (Session::Unlocked, ONLINE, Quiet, ContextClear),
            (Session::Unlocked, OFFLINE, Watch, OfflineObserved),
            (Session::Unlocked, OFFLINE, Watch, OfflineObserved),
            (Session::Locked, OFFLINE, Quiet, Locked),
            (Session::Unknown, OFFLINE, Unjudged, UnavailableTelemetry),
            (
                Session::Unlocked,
                missing_power,
                Unjudged,
                UnavailableTelemetry,
            ),
            (Session::Unlocked, OFFLINE, Watch, OfflineObserved),
            (Session::Unlocked, OFFLINE, Watch, OfflineObserved),
            (Session::Unlocked, OFFLINE, Escalate, OfflineSustained),
            (Session::Unlocked, OFFLINE, Watch, AlreadyEscalated),
            (Session::Unlocked, OFFLINE, Watch, AlreadyEscalated),
            (Session::Unlocked, OFFLINE, Quiet, LongIdle),
            (Session::Unlocked, ONLINE, Watch, Recovering),
            (Session::Unlocked, ONLINE, Quiet, ContextClear),
            (Session::Unlocked, OFFLINE, Watch, OfflineObserved),
            (Session::Unlocked, OFFLINE, Watch, OfflineObserved),
        ]
        .into_iter()
        .enumerate()
        {
            let ms = tick as i64 * 1_000;
            host.poll_with_coarse_signals(noon(ms), ms, session, signals)
                .unwrap();
            assert_eq!(
                host.desktop_status().situation,
                Some(SituationAssessment { decision, reason }),
                "tick {tick}"
            );
            let expected = (tick >= 8).then_some(ResidentEscalationDraft {
                advice: EscalationDraft {
                    situation: Escalate,
                    reason: OfflineSustained,
                    duration: UnderOneMinute,
                },
                tick_seconds: 8,
                age: EscalationDraftAge::UnderOneMinute,
            });
            assert_eq!(
                host.desktop_status().latest_escalation_draft(noon(ms)),
                expected,
                "draft at tick {tick}"
            );
        }
    }

    #[test]
    fn escalation_draft_availability_distinguishes_an_empty_and_missing_holder() {
        let host = ResidentController::new(noon(0), None, Duration::ZERO, vec![]).unwrap();
        assert_eq!(
            host.desktop_status().escalation_draft_availability(noon(0)),
            EscalationDraftAvailability::Unknown,
        );

        let host =
            ResidentController::start_with_desktop(noon(0), vec![], Samples::default(), IDLE_ONLY)
                .unwrap();
        assert_eq!(
            host.desktop_status().escalation_draft_availability(noon(0)),
            EscalationDraftAvailability::None,
        );
    }

    #[test]
    fn escalation_draft_availability_reports_a_failed_resident_read() {
        use std::{
            panic::{AssertUnwindSafe, catch_unwind},
            sync::Mutex,
        };

        let host =
            ResidentController::start_with_desktop(noon(0), vec![], Samples::default(), IDLE_ONLY)
                .unwrap();
        let host = Mutex::new(host);
        let availability = || {
            EscalationDraftAvailability::from_status_read(
                host.lock().map(|host| host.desktop_status()),
                noon(0),
            )
        };
        assert_eq!(availability(), EscalationDraftAvailability::None);

        let failed = catch_unwind(AssertUnwindSafe(|| {
            let _guard = host.lock().unwrap();
            panic!("poison the resident status lock");
        }));
        assert!(failed.is_err());
        assert_eq!(availability(), EscalationDraftAvailability::Unreadable);
    }

    #[test]
    fn escalation_draft_survives_the_telemetry_window_and_reports_its_age() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 8].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        for ms in [0, 1_000, 2_000, 3_000, 6_000, 8_000] {
            host.poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, OFFLINE)
                .unwrap();
        }
        let before_gap = host.desktop_status();
        let first = before_gap.latest_escalation_draft(noon(8_000)).unwrap();
        assert_eq!(first.tick_seconds, 2);
        assert_eq!(
            before_gap.escalation_draft_availability(noon(8_000)),
            EscalationDraftAvailability::Present
        );
        assert_eq!(
            before_gap.escalation_draft_availability(noon(1_999)),
            EscalationDraftAvailability::Unknown
        );
        assert_eq!(before_gap.latest_escalation_draft(noon(1_999)), None);

        // Exercise the no-poll read and a later poll using the fresh reading.
        assert_eq!(
            before_gap.latest_escalation_draft(noon(61_999)),
            Some(first)
        );
        host.poll_with_coarse_signals(noon(62_000), 62_000, Session::Unlocked, OFFLINE)
            .unwrap();
        let after_gap = host.desktop_status();
        assert_eq!(after_gap.situation.unwrap().reason, AlreadyEscalated);
        for (ms, age) in [
            (62_000, EscalationDraftAge::OneToUnderTenMinutes),
            (601_999, EscalationDraftAge::OneToUnderTenMinutes),
            (602_000, EscalationDraftAge::TenMinutesOrMore),
        ] {
            assert_eq!(
                after_gap.latest_escalation_draft(noon(ms)),
                Some(ResidentEscalationDraft { age, ..first })
            );
        }

        // A lock and later gap preserve the outstanding draft.
        host.poll_with_coarse_signals(noon(63_000), 63_000, Session::Locked, OFFLINE)
            .unwrap();
        host.poll_with_coarse_signals(noon(69_000), 69_000, Session::Unlocked, OFFLINE)
            .unwrap();
        assert_eq!(
            host.desktop_status().latest_escalation_draft(noon(69_000)),
            Some(ResidentEscalationDraft {
                age: EscalationDraftAge::OneToUnderTenMinutes,
                ..first
            })
        );
    }

    #[test]
    fn escalation_draft_expires_ten_minutes_after_confirmed_recovery() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 9].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        for (ms, signals) in [
            (0, OFFLINE),
            (1_000, OFFLINE),
            (2_000, OFFLINE),
            (3_000, ONLINE),
            (4_000, OFFLINE),
            (5_000, ONLINE),
            (6_000, ONLINE),
            (7_000, ONLINE),
        ] {
            host.poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, signals)
                .unwrap();
        }
        let status = host.desktop_status();
        assert_eq!(status.situation.unwrap().reason, ContextClear);
        let deadline = 6_000 + DRAFT_RECOVERY_GRACE_MS;
        let retained = status.latest_escalation_draft(noon(deadline - 1)).unwrap();
        assert_eq!(retained.tick_seconds, 2);
        assert_eq!(retained.age, EscalationDraftAge::TenMinutesOrMore);
        assert_eq!(status.latest_escalation_draft(noon(deadline)), None);
        assert_eq!(
            status.escalation_draft_availability(noon(deadline - 1)),
            EscalationDraftAvailability::Present
        );
        assert_eq!(
            status.escalation_draft_availability(noon(deadline)),
            EscalationDraftAvailability::Expired
        );

        host.poll_with_coarse_signals(noon(deadline), deadline, Session::Unlocked, ONLINE)
            .unwrap();
        assert_eq!(
            host.desktop_status()
                .escalation_draft_availability(noon(deadline)),
            EscalationDraftAvailability::Expired
        );
    }

    #[test]
    fn new_escalation_draft_supersedes_the_previous_episodes_draft() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 10].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        for (ms, signals) in [
            (0, OFFLINE),
            (1_000, OFFLINE),
            (2_000, OFFLINE),
            (3_000, ONLINE),
            (4_000, ONLINE),
            (60_000, ONLINE),
            (61_000, ONLINE),
            (62_000, OFFLINE),
            (63_000, OFFLINE),
        ] {
            host.poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, signals)
                .unwrap();
        }
        let first = host
            .desktop_status()
            .latest_escalation_draft(noon(63_000))
            .unwrap();
        assert_eq!(first.tick_seconds, 2);
        assert_eq!(first.age, EscalationDraftAge::OneToUnderTenMinutes);

        host.poll_with_coarse_signals(noon(64_000), 64_000, Session::Unlocked, OFFLINE)
            .unwrap();
        let status = host.desktop_status();
        assert_eq!(
            status.latest_escalation_draft(noon(64_000)),
            Some(ResidentEscalationDraft {
                tick_seconds: 64,
                age: EscalationDraftAge::UnderOneMinute,
                ..first
            })
        );
        let previous_deadline = 4_000 + DRAFT_RECOVERY_GRACE_MS;
        assert_eq!(
            status
                .latest_escalation_draft(noon(previous_deadline))
                .unwrap()
                .tick_seconds,
            64
        );
    }

    #[test]
    fn escalation_draft_hits_the_hard_cap_during_an_unrecovered_episode() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 7].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        let deadline = 2_000 + DRAFT_MAX_AGE_MS;
        for ms in [0, 1_000, 2_000, deadline - 2_000, deadline - 1_000] {
            host.poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, OFFLINE)
                .unwrap();
        }
        let status = host.desktop_status();
        assert_eq!(status.situation.unwrap().reason, AlreadyEscalated);
        let retained = status.latest_escalation_draft(noon(deadline - 1)).unwrap();
        assert_eq!(retained.tick_seconds, 2);
        assert_eq!(retained.age, EscalationDraftAge::TenMinutesOrMore);
        assert_eq!(status.latest_escalation_draft(noon(deadline)), None);

        assert_eq!(
            status.escalation_draft_availability(noon(deadline)),
            EscalationDraftAvailability::Expired
        );

        let wall = noon(deadline - 1);
        host.poll_with_coarse_signals(wall, deadline, Session::Unlocked, OFFLINE)
            .unwrap();
        assert_eq!(
            host.desktop_status().situation.unwrap().reason,
            AlreadyEscalated
        );
        let status = host.desktop_status();
        assert_eq!(status.latest_draft, DraftState::Expired);
        assert_eq!(status.latest_escalation_draft(wall), None);
        assert_eq!(
            status.escalation_draft_availability(wall),
            EscalationDraftAvailability::Expired
        );

        host.pause(noon(deadline), Pause::Sensing);
        assert_eq!(
            host.desktop_status()
                .escalation_draft_availability(noon(deadline)),
            EscalationDraftAvailability::None
        );
    }

    #[test]
    fn situation_poll_honors_workspace_dismissal_until_expiry() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 61].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        host.record_dismissal(ACTION_OPEN_WORKSPACE, noon(0).unix_ms);
        for tick in 0..=60 {
            let ms = tick * 1_000;
            host.poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, OFFLINE)
                .unwrap();
            let (decision, reason) = match tick {
                0..=1 => (Watch, OfflineObserved),
                60 => (Escalate, OfflineSustained),
                _ => (Watch, DismissalCooldown),
            };
            assert_eq!(
                host.desktop_status().situation,
                Some(SituationAssessment { decision, reason })
            );
            let expected = (tick == 60).then_some(ResidentEscalationDraft {
                advice: EscalationDraft {
                    situation: Escalate,
                    reason: OfflineSustained,
                    duration: OneMinuteOrMore,
                },
                tick_seconds: 60,
                age: EscalationDraftAge::UnderOneMinute,
            });
            assert_eq!(
                host.desktop_status().latest_escalation_draft(noon(ms)),
                expected
            );
        }
    }

    fn work_events(
        host: &mut ResidentController<Vec<crate::resident::DropAudit>>,
        ms: i64,
    ) -> Vec<WorkSessionEvent> {
        host.audited_recall(noon(ms), Session::Unlocked, PrivacyLevel::Internal, 16)
            .unwrap()
            .records
            .into_iter()
            .filter_map(|record| match record.evidence {
                Evidence::WorkSession(event) => Some(event),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn work_session_records_duration_and_interruption_from_desktop_polls() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0, 0, 35, 0, 0].into_iter().chain([35; 301]).collect(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        for tick in 0..=305 {
            let ms = tick * 1_000;
            host.poll_with_session(noon(ms), ms, Session::Unlocked)
                .unwrap();
            if tick == 0 {
                assert!(work_events(&mut host, ms).is_empty());
            } else if tick == 1 {
                assert_eq!(work_events(&mut host, ms), [WorkSessionEvent::Started]);
            }
        }
        assert_eq!(
            work_events(&mut host, 305_000),
            [WorkSessionEvent::Ended {
                duration_bucket: Some(DurationBucket::UnderMinute),
                interruption_count: 1,
            }]
        );
    }

    #[test]
    fn a_poll_gap_ends_work_session_as_incomplete() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0; 3].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        for ms in [0, 1_000, 6_000] {
            host.poll_with_session(noon(ms), ms, Session::Unlocked)
                .unwrap();
        }
        assert_eq!(
            work_events(&mut host, 6_000),
            [
                WorkSessionEvent::Ended {
                    duration_bucket: None,
                    interruption_count: 0
                },
                WorkSessionEvent::Started,
            ]
        );
    }

    #[test]
    fn daily_focus_without_observations_is_no_data() {
        let host =
            ResidentController::start_with_desktop(noon(0), vec![], Samples::default(), IDLE_ONLY)
                .unwrap();
        assert_eq!(host.daily_focus(noon(LIVE_MS)), DailyFocusSummary::NoData);
    }

    #[test]
    fn daily_focus_marks_silence_without_crediting_it() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples {
                idle: [0, 0, 35, 0, 0, 0].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        for ms in [0, 1_000, 2_000, 3_000, 4_000] {
            host.poll_with_session(noon(ms), ms, Session::Unlocked)
                .unwrap();
        }
        let expected = |has_unknown_gaps| DailyFocusSummary::Summarized {
            total_focus: Some(DurationBucket::UnderMinute),
            longest_stretch: Some(DurationBucket::UnderMinute),
            interruptions: InterruptionBucket::Few,
            has_unknown_gaps,
        };
        assert_eq!(host.daily_focus(noon(4_000 + LIVE_MS - 1)), expected(false));
        assert_eq!(host.daily_focus(noon(4_000 + LIVE_MS)), expected(true));
        assert_eq!(host.daily_focus(noon(1_800_000)), expected(true));
        host.poll_with_session(noon(1_800_000), 1_800_000, Session::Unlocked)
            .unwrap();
        assert_eq!(host.daily_focus(noon(1_800_000)), expected(true));
    }

    #[test]
    fn daily_focus_rolls_over_at_beijing_midnight_with_a_utc_clock() {
        let at = |ms| Clock {
            unix_ms: 57_600_000 + ms,
            offset_minutes_east: 0,
        };
        let mut host = ResidentController::start_with_desktop(
            at(-2_000),
            vec![],
            Samples {
                idle: [0; 4].into(),
                ..Samples::default()
            },
            IDLE_ONLY,
        )
        .unwrap();
        for ms in [0, 1_000] {
            host.poll_with_session(at(ms - 2_000), ms, Session::Unlocked)
                .unwrap();
        }
        let credited = DailyFocusSummary::Summarized {
            total_focus: Some(DurationBucket::UnderMinute),
            longest_stretch: Some(DurationBucket::UnderMinute),
            interruptions: InterruptionBucket::None,
            has_unknown_gaps: false,
        };
        assert_eq!(host.daily_focus(at(-1_000)), credited);
        assert_eq!(host.daily_focus(at(0)), DailyFocusSummary::NoData);
        host.poll_with_session(at(0), 2_000, Session::Unlocked)
            .unwrap();
        assert_eq!(
            host.daily_focus(at(0)),
            DailyFocusSummary::Summarized {
                total_focus: None,
                longest_stretch: None,
                interruptions: InterruptionBucket::None,
                has_unknown_gaps: false,
            }
        );
        host.poll_with_session(at(1_000), 3_000, Session::Unlocked)
            .unwrap();
        assert_eq!(host.daily_focus(at(1_000)), credited);
    }

    #[test]
    fn permission_off_yields_no_situation_or_work_session_data() {
        let mut host = ResidentController::start_with_desktop(
            noon(0),
            vec![],
            Samples::default(),
            PollSelection::default(),
        )
        .unwrap();
        for ms in [0, 1_000, 2_000] {
            assert_eq!(
                host.poll_with_coarse_signals(noon(ms), ms, Session::Unlocked, OFFLINE)
                    .unwrap(),
                0
            );
            assert_eq!(host.desktop_status().situation, None);
        }
        assert!(work_events(&mut host, 2_000).is_empty());
    }

    #[test]
    fn active_foreground_review_obeys_dismissal_cooldown() {
        let cases = [
            (false, ACTION_OPEN_WORKSPACE, 1, false),
            (false, "other_action", 1, true),
            (false, ACTION_OPEN_WORKSPACE, 0, true),
            (false, ACTION_OPEN_WORKSPACE, 60_001, true),
            (true, "other_action", 1, false),
        ];
        for (quiet, kind, dismissed_at, allowed) in cases {
            let at = |ms| Clock {
                offset_minutes_east: if quiet { 720 } else { 0 },
                ..noon(ms)
            };
            let mut host = ResidentController::start_with_desktop(
                at(0),
                vec![],
                Samples {
                    apps: ["A.exe", "B.exe"].into(),
                    idle: [0; 2].into(),
                },
                PollSelection {
                    foreground: true,
                    idle: true,
                },
            )
            .unwrap();
            host.poll_with_session(at(59_000), 0, Session::Unlocked)
                .unwrap();
            // In the rollback case the dismissal clock is ahead of the next
            // poll, while the poll sequence itself still passes resident policy.
            host.record_dismissal(kind, at(dismissed_at).unix_ms);
            host.poll_with_session(at(60_000), 1_000, Session::Unlocked)
                .unwrap();
            assert_eq!(
                host.policy.job_admission(Session::Unlocked),
                if quiet {
                    JobAdmission::Quiet
                } else {
                    JobAdmission::Open
                }
            );
            assert_eq!(host.desktop_status().pending_escalations, 1);
            assert_eq!(
                host.take_active_foreground_review(Session::Unlocked)
                    .unwrap(),
                allowed,
                "dismissed {kind} at offset {dismissed_at} ms"
            );
        }
    }

    #[test]
    fn launch_is_off_by_default_and_sensors_can_be_enabled_independently() {
        for (foreground, idle) in [(false, false), (false, true), (true, false)] {
            let source = Samples {
                idle: idle.then_some(0).into_iter().collect(),
                apps: foreground.then_some("App.exe").into_iter().collect(),
            };
            let mut host = ResidentController::start_with_desktop(
                CLOCK,
                vec![],
                source,
                PollSelection { foreground, idle },
            )
            .unwrap();
            assert_eq!(
                host.poll_with_session(CLOCK, 0, Session::Unlocked).unwrap(),
                usize::from(idle)
            );
            assert_eq!(
                host.desktop_status().wake_decision,
                if idle {
                    Some(WakeReason::NoWake)
                } else {
                    foreground.then_some(WakeReason::IdleUnknown)
                }
            );
        }
    }

    #[test]
    fn wake_uses_the_whole_batch_and_releases_a_coalesced_change_once() {
        use WakeReason::*;

        const CANARY: &str = "Private-Canary.exe";
        let source = Samples {
            apps: [
                "A.exe", "A.exe", "A.exe", "A.exe", "A.exe", "A.exe", "A.exe", "A.exe", CANARY,
                CANARY,
            ]
            .into(),
            idle: [120, 0, 0, 0, 0, 0, 0, 0, 0, 0].into(),
        };
        let mut host = ResidentController::start_with_desktop(
            CLOCK,
            vec![],
            source,
            PollSelection {
                foreground: true,
                idle: true,
            },
        )
        .unwrap();
        let initial = host.desktop_status().wake_explanation;
        assert_eq!(initial.reason().code(), "unknown");
        assert_eq!(initial.line(), "Wake decision reason unavailable.");

        for (tick, count, reason, pending) in [
            (0, 1, NoWake, 0),
            (1, 2, Suppressed, 0),
            (2, 0, NoWake, 0),
            (3, 0, NoWake, 0),
            (4, 0, NoWake, 0),
            (5, 0, NoWake, 0),
            (6, 0, Coalesced, 1),
            (7, 0, NoWake, 1),
            (8, 0, NoWake, 1),
            (9, 1, ActiveForeground, 2),
        ] {
            let ms = tick * 1_000;
            assert_eq!(
                host.poll_with_session(at(ms), ms, Session::Unlocked)
                    .unwrap(),
                count
            );
            let status = host.desktop_status();
            assert_eq!(status.wake_decision, Some(reason), "poll {tick}");
            assert_eq!(status.pending_escalations, pending, "poll {tick}");
            assert_eq!(
                reason.decision(),
                if matches!(tick, 6 | 9) {
                    "escalate"
                } else {
                    "quiet"
                }
            );
            let wake = status.wake_decision.unwrap();
            assert!(!format!("{status:?} {} ({})", wake.decision(), wake.code()).contains(CANARY));
            if tick == 6 {
                assert_eq!(
                    status.wake_explanation.line(),
                    "Woke to review deferred requests while the desktop was active (1 deferred request)."
                );
            }
        }

        let last_explanation = host.desktop_status().wake_explanation;
        for (tick, session, reason) in [
            (10, Session::Locked, SessionLocked),
            (11, Session::Locked, SessionLocked),
            (12, Session::Unknown, SessionUnknown),
        ] {
            let ms = tick * 1_000;
            assert_eq!(host.poll_with_session(at(ms), ms, session).unwrap(), 0);
            let status = host.desktop_status();
            assert_eq!(status.wake_decision, Some(reason));
            assert_eq!(status.wake_explanation, last_explanation);
            assert_eq!(status.pending_escalations, 0);
            assert_eq!(status.cleared_escalations, 2);
            assert_eq!(status.last_escalation_sequence, Some(2));
            assert_eq!(reason.decision(), "quiet");
        }
        host.pause(at(13_000), Pause::Sensing);
        assert_eq!(host.desktop_status().wake_decision, Some(ResidentInactive));
        assert_eq!(
            host.poll_with_session(at(13_000), 13_000, Session::Unlocked)
                .unwrap(),
            0
        );
        assert_eq!(host.desktop_status().wake_decision, Some(ResidentInactive));
    }

    #[test]
    fn escalation_coalesces_across_a_drain_and_rearms_on_quiet() {
        use WakeReason::*;

        const CANARY: &str = "Private-Canary.exe";
        let source = Samples {
            apps: ["A.exe", CANARY, CANARY, "C.exe", "C.exe"].into(),
            idle: [0; 5].into(),
        };
        let mut host = ResidentController::start_with_desktop(
            CLOCK,
            vec![],
            source,
            PollSelection {
                foreground: true,
                idle: true,
            },
        )
        .unwrap();
        assert_eq!(host.desktop_status().pending_escalations, 0);
        for (tick, reason, pending, sequence, suppressed) in [
            (0, NoWake, 0, None, 0),
            (1, ActiveForeground, 1, Some(1), 0),
            (2, ActiveForeground, 0, Some(1), 1),
            (3, NoWake, 0, Some(1), 1),
            (4, ActiveForeground, 1, Some(2), 1),
        ] {
            let ms = tick * 1_000;
            host.poll_with_session(at(ms), ms, Session::Unlocked)
                .unwrap();
            let status = host.desktop_status();
            assert_eq!(status.wake_decision, Some(reason), "poll {tick}");
            assert_eq!(status.pending_escalations, pending);
            assert_eq!(status.last_escalation_sequence, sequence);
            assert_eq!(status.suppressed_escalation_polls, suppressed);
            let explanation = status.wake_explanation;
            let line = explanation.line();
            let expected = if reason == NoWake {
                ("no_wake_requested", "Stayed quiet because no wake was due.")
            } else {
                ("foreground_changed", "Woke after a foreground change.")
            };
            assert_eq!((explanation.reason().code(), line.as_str()), expected);
            assert!(!format!("{status:?}").contains(CANARY));
            assert!(!line.contains(CANARY));
            if pending == 1 {
                assert_eq!(host.desktop_status(), status);
                let drained = host.drain_escalation_intents();
                assert!(!format!("{drained:?}").contains(CANARY));
                assert_eq!(
                    drained,
                    [EscalationIntent {
                        sequence: sequence.unwrap(),
                        reason,
                        resident_state: State::Running,
                    }]
                );
                assert_eq!(host.desktop_status().pending_escalations, 0);
                assert!(host.drain_escalation_intents().is_empty());
            }
        }
    }

    #[test]
    fn pause_and_unknown_session_clear_pending_intents() {
        for pause in [Some(Pause::Sensing), Some(Pause::Full), None] {
            let source = Samples {
                apps: ["A.exe", "A.exe", "A.exe", "A.exe", "B.exe", "B.exe"].into(),
                idle: [0; 6].into(),
            };
            let mut host = ResidentController::start_with_desktop(
                CLOCK,
                vec![],
                source,
                PollSelection {
                    foreground: true,
                    idle: true,
                },
            )
            .unwrap();
            for ms in [0, 1_000] {
                host.poll_with_session(at(ms), ms, Session::Unlocked)
                    .unwrap();
            }
            assert_eq!(host.desktop_status().pending_escalations, 1);
            if let Some(mode) = pause {
                host.pause(at(1_200), mode);
            } else {
                // Session loss applies before the sampling interval elapses.
                host.poll_with_session(at(1_200), 1_200, Session::Unknown)
                    .unwrap();
            }
            let status = host.desktop_status();
            assert_eq!(status.pending_escalations, 0);
            assert_eq!(status.last_escalation_sequence, Some(1));
            assert_eq!(status.cleared_escalations, 1);
            assert!(host.drain_escalation_intents().is_empty());
            if pause.is_some() {
                host.poll_with_session(at(1_300), 1_300, Session::Unlocked)
                    .unwrap();
                host.resume(at(1_400));
                assert_eq!(host.desktop_status().pending_escalations, 0);
            }
            for ms in [2_000, 3_000] {
                host.poll_with_session(at(ms), ms, Session::Unlocked)
                    .unwrap();
            }
            if pause.is_some() {
                let rebased = host.desktop_status();
                assert_eq!(rebased.pending_escalations, 0);
                assert_eq!(rebased.last_escalation_sequence, Some(1));
                for ms in [4_000, 5_000] {
                    host.poll_with_session(at(ms), ms, Session::Unlocked)
                        .unwrap();
                }
            }
            let status = host.desktop_status();
            assert_eq!(status.pending_escalations, 1);
            assert_eq!(status.last_escalation_sequence, Some(2));

            // Emergency revocation sees the clock rollback before shutdown.
            host.stop(at(if pause.is_some() { 4_900 } else { 2_900 }));
            assert_eq!(host.policy().state(), State::Stopped);
            let status = host.desktop_status();
            assert_eq!(status.pending_escalations, 0);
            assert_eq!(status.cleared_escalations, 2);
            assert!(host.drain_escalation_intents().is_empty());
        }
    }

    #[test]
    fn escalation_overflow_evicts_the_oldest_and_keeps_drain_order() {
        let source = Samples::default();
        let mut host =
            ResidentController::start_with_desktop(CLOCK, vec![], source, PollSelection::default())
                .unwrap();
        let outbox = &mut host.desktop.as_mut().unwrap().outbox;
        for _ in 0..ESCALATION_CAPACITY + 2 {
            outbox.observe(WakeReason::ActiveForeground);
            outbox.observe(WakeReason::NoWake);
        }
        let status = host.desktop_status();
        assert_eq!(status.pending_escalations, ESCALATION_CAPACITY);
        assert_eq!(status.dropped_escalations, 2);
        assert_eq!(status.cleared_escalations, 0);
        let last = ESCALATION_CAPACITY as u64 + 2;
        assert_eq!(status.last_escalation_sequence, Some(last));
        let sequences: Vec<_> = host
            .drain_escalation_intents()
            .into_iter()
            .map(|intent| intent.sequence)
            .collect();
        assert_eq!(sequences, (3..=last).collect::<Vec<_>>());
        assert_eq!(host.desktop_status().last_escalation_sequence, Some(last));
        assert!(host.drain_escalation_intents().is_empty());
    }

    #[test]
    fn desktop_changes_use_the_audited_sink_and_forget_comparisons_at_gaps() {
        let source = Samples {
            apps: [
                "A.exe",
                "A.exe",
                "B.exe",
                "B.exe",
                "B.exe",
                "B.exe",
                "B.exe",
                "Discard.exe",
                "C.exe",
                "D.exe",
                "D.exe",
                "E.exe",
                "E.exe",
                "E.exe",
            ]
            .into(),
            idle: [0, 0, 35, 35, 35, 35, 35, 35, 35, 35, 35, 35, 35, 35].into(),
        };
        let mut host = ResidentController::start_with_desktop(
            CLOCK,
            vec![],
            source,
            PollSelection {
                foreground: true,
                idle: true,
            },
        )
        .unwrap();
        assert_eq!(host.poll(CLOCK).unwrap(), 0);
        assert!(host.begin_source(CLOCK, SourceId::ForegroundApp).is_err());
        let before = host.verify_empty_audit_details().unwrap();
        for (ms, session, expected) in [
            (0, Session::Unlocked, 1),
            (500, Session::Unlocked, 0),
            (1_000, Session::Unlocked, 1),
            (2_000, Session::Unlocked, 1),
            (3_000, Session::Unlocked, 1),
            (4_000, Session::Unlocked, 0),
        ] {
            assert_eq!(
                host.poll_with_session(at(ms), ms, session).unwrap(),
                expected
            );
        }
        // Even a pause and resume between ticks invalidates comparisons.
        host.pause(at(4_100), Pause::Sensing);
        host.resume(at(4_200));
        for (ms, session, expected) in [
            (5_000, Session::Unlocked, 1),
            (6_000, Session::Unlocked, 1),
            (7_000, Session::Unlocked, 0),
            (8_000, Session::Locked, 0),
            (9_000, Session::Unlocked, 1),
            (10_000, Session::Unknown, 0),
            (11_000, Session::Unlocked, 1),
            (12_000, Session::Unlocked, 1),
        ] {
            assert_eq!(
                host.poll_with_session(at(ms), ms, session).unwrap(),
                expected
            );
        }
        // A forward wall-clock jump can expire a pending foreground sample.
        for (wall, tick, expected) in [
            (13_000, 13_000, 0),
            (20_000, 14_000, 1),
            (21_000, 15_000, 1),
        ] {
            assert_eq!(
                host.poll_with_session(at(wall), tick, Session::Unlocked)
                    .unwrap(),
                expected
            );
        }
        host.pause(at(22_000), Pause::Full);
        assert_eq!(
            host.poll_with_session(at(22_000), 16_000, Session::Unlocked)
                .unwrap(),
            0
        );
        assert_eq!(host.verify_empty_audit_details().unwrap() - before, 11);
        let state = host.agent.state().unwrap();
        let now = at(22_000).unix_ms as u64;
        assert_eq!(
            state
                .memory
                .view(now, PrivacyLevel::Internal, 16)
                .records
                .iter()
                .filter(|record| matches!(record.evidence, Evidence::Episode { .. }))
                .count(),
            6
        );
        let episodes = state.memory.view(now, PrivacyLevel::Sensitive, 16);
        assert_eq!(
            episodes
                .records
                .iter()
                .filter(|episode| episode.privacy == PrivacyLevel::Sensitive)
                .count(),
            5
        );
        let stored = state.store.recent_facts(16).unwrap();
        assert_eq!(stored.len(), 6);
        assert!(
            state
                .store
                .export_summary()
                .unwrap()
                .iter()
                .any(|row| row.category == SummaryCategory::PrivateMarker
                    && row.label == Some(PrivacyLevel::Sensitive)
                    && row.count == 5)
        );
        assert!(
            stored
                .iter()
                .all(|fact| fact.source == IDLE_SOURCE && fact.privacy == PrivacyLevel::Internal)
        );
        assert_eq!(stored.last().unwrap().payload["bucket"], "active");
        assert_eq!(stored.first().unwrap().payload["bucket"], "idle");
    }
}
