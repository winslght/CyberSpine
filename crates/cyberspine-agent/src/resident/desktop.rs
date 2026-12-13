//! Opt-in desktop collection on the resident's synchronous poll path.
use super::{
    AuditSink, Clock, Error, Fact, ResidentController, SensorDescriptor, Session, SourceId, State,
};
use cyberspine_cognition::wake_gate::{DesktopSignals, WakeDecision, WakeGate, WakeRequest};
use cyberspine_core::PrivacyLevel;
use cyberspine_sensing::desktop::DesktopAdapter;
use cyberspine_sensing::desktop::{FOREGROUND_APP, FOREGROUND_SOURCE, IDLE_SOURCE, IDLE_STATE};
pub use cyberspine_sensing::desktop::{PollSelection, PollSource, PollUnavailable};
#[cfg(windows)]
pub use cyberspine_sensing::desktop::{WindowsPollSource, session_locked};
use cyberspine_store::Retention;
use std::time::Duration;

pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
const LIVE_MS: i64 = 5_000;
const RETENTION_INTERVAL_MS: i64 = 60_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DesktopStatus {
    pub wake_decision: Option<WakeReason>,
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
        match self {
            Self::ActiveForeground | Self::Coalesced => "escalate",
            _ => "quiet",
        }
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

pub(super) struct Desktop {
    adapter: DesktopAdapter<Box<dyn PollSource + Send>>,
    last_poll: Option<(i64, i64)>,
    last_retention_ms: i64,
    wake_gate: WakeGate,
    idle_sample: Option<Fact>,
    wake_decision: Option<WakeReason>,
}

impl Desktop {
    pub(super) fn clear(&mut self) {
        self.adapter.clear_unselected(PollSelection::default());
        self.idle_sample = None;
        self.reset_wake();
    }

    fn reset_wake(&mut self) {
        self.wake_gate = WakeGate::default();
        self.wake_decision = None;
    }

    fn decide_wake(&mut self, clock: Clock, monotonic_ms: i64, foreground: Option<&Fact>) {
        let signals =
            DesktopSignals::from_facts(clock.unix_ms, self.idle_sample.as_ref(), foreground);
        // This poll supplies observations. It has no scheduled or urgent request.
        self.wake_decision = Some(
            match self
                .wake_gate
                .step(monotonic_ms, signals, WakeRequest::None)
            {
                WakeDecision::Legacy => WakeReason::IdleUnknown,
                WakeDecision::Quiet => WakeReason::NoWake,
                WakeDecision::Suppressed => WakeReason::Suppressed,
                WakeDecision::Reevaluate { coalesced: 0 } => WakeReason::ActiveForeground,
                WakeDecision::Reevaluate { .. } => WakeReason::Coalesced,
            },
        );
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
        let source: Box<dyn PollSource + Send> = Box::new(source);
        host.desktop = Some(Desktop {
            adapter: DesktopAdapter::new(source, POLL_INTERVAL.as_millis() as i64, 30, 120)
                .map_err(|_| Error::Unavailable)?,
            last_poll: None,
            last_retention_ms: clock.unix_ms,
            wake_gate: WakeGate::default(),
            idle_sample: None,
            wake_decision: None,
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

    /// Local status for the trusted desktop host.
    pub fn desktop_status(&self) -> DesktopStatus {
        let wake_decision = self.desktop.as_ref().and_then(|desktop| {
            let enabled = self.policy.enabled(SourceId::ForegroundApp)
                || self.policy.enabled(SourceId::IdleTime);
            if enabled && self.policy.state() != State::Running {
                Some(WakeReason::ResidentInactive)
            } else {
                desktop.wake_decision
            }
        });
        DesktopStatus { wake_decision }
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

    pub(super) fn clear_disabled_desktop(&mut self) {
        let selection = self.desktop_selection();
        if let Some(desktop) = &mut self.desktop {
            desktop.adapter.clear_unselected(selection);
            if !selection.idle {
                desktop.idle_sample = None;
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
    ) -> Result<usize, Error> {
        let selection = self.desktop_selection();
        let Some(desktop) = &mut self.desktop else {
            return Ok(0);
        };
        let selected = selection.foreground || selection.idle;
        let blocked = session != Session::Unlocked || !selected;
        if blocked {
            desktop.clear();
            if selected {
                desktop.wake_decision = match session {
                    Session::Locked => Some(WakeReason::SessionLocked),
                    Session::Unknown => Some(WakeReason::SessionUnknown),
                    Session::Unlocked => None,
                };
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
            return Ok(0);
        }
        if let Some((previous_tick, previous_wall)) = desktop.last_poll {
            let elapsed = monotonic_ms.saturating_sub(previous_tick);
            if elapsed < POLL_INTERVAL.as_millis() as i64 {
                return Ok(0);
            }
            if elapsed >= LIVE_MS || clock.unix_ms.saturating_sub(previous_wall) >= LIVE_MS {
                // A long gap or forward wall-clock jump can expire a pending sample.
                desktop.clear();
            }
        }
        desktop.last_poll = Some((monotonic_ms, clock.unix_ms));
        let batch = desktop.adapter.poll(monotonic_ms, clock.unix_ms, selection);
        let Ok(batch) = batch else {
            desktop.clear();
            return Err(Error::Unavailable);
        };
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
                        desktop.clear();
                    }
                    return Err(error);
                }
            }
        }
        if let Some(desktop) = &mut self.desktop {
            if idle.is_some() {
                desktop.idle_sample = idle;
            }
            // Empty polls advance dwell without replaying a foreground change.
            desktop.decide_wake(clock, monotonic_ms, foreground.as_ref());
        }
        Ok(inserted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resident::{Pause, synthetic::CLOCK};
    use cyberspine_store::SummaryCategory;
    use std::collections::VecDeque;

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
        for (tick, count, reason) in [
            (0, 1, NoWake),
            (1, 2, Suppressed),
            (2, 0, NoWake),
            (3, 0, NoWake),
            (4, 0, NoWake),
            (5, 0, NoWake),
            (6, 0, Coalesced),
            (7, 0, NoWake),
            (8, 0, NoWake),
            (9, 1, ActiveForeground),
        ] {
            let ms = tick * 1_000;
            assert_eq!(
                host.poll_with_session(at(ms), ms, Session::Unlocked)
                    .unwrap(),
                count
            );
            let status = host.desktop_status();
            assert_eq!(status.wake_decision, Some(reason), "poll {tick}");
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
        }

        for (tick, session, reason) in [
            (10, Session::Locked, SessionLocked),
            (11, Session::Locked, SessionLocked),
            (12, Session::Unknown, SessionUnknown),
        ] {
            let ms = tick * 1_000;
            assert_eq!(host.poll_with_session(at(ms), ms, session).unwrap(), 0);
            assert_eq!(host.desktop_status().wake_decision, Some(reason));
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
                .len(),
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
