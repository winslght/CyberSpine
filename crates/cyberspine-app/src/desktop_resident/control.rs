use super::{
    Host, clock, elapsed_ms, overview::RecentActivity, perception_freshness, plugins::Selection,
    session, suggestions::Suggestions,
};
use cyberspine_agent::{
    Error,
    resident::{Clock, LifecycleState, Pause},
};
use cyberspine_ipc::{
    ControlHandler, ControlRejectReason, ControlReply, ControlRequest, ControlRevision,
    ControlState, ControlStatus, SuggestionCommand, SuggestionStatus, today::ActivityChangeKind,
};
use cyberspine_topbrain::Cancellation;
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};

pub(super) struct Control {
    host: Arc<Mutex<Host>>,
    gate: Mutex<Gate>,
    start: Instant,
}

impl Control {
    pub(super) fn new(host: Arc<Mutex<Host>>, start: Instant) -> Result<Self, Error> {
        let (mode, lifecycle) = {
            let host = host.lock().map_err(|_| Error::Unavailable)?;
            (mode(&host), host.policy().state())
        };
        let revision = ControlRevision::new_instance().map_err(|_| Error::Unavailable)?;
        Ok(Self {
            host,
            gate: Mutex::new(Gate {
                mode,
                lifecycle,
                revision,
                sensing_revision: revision,
                last_transition: None,
                drained_from: None,
                flight: None,
                recent: RecentActivity::default(),
                suggestions: None,
                plugins: Selection::default(),
                plugin_inventory: None,
                sensor_switches: None,
            }),
            start,
        })
    }

    pub(super) fn with_suggestions(mut self, suggestions: Suggestions) -> Result<Self, Error> {
        self.gate
            .get_mut()
            .map_err(|_| Error::Unavailable)?
            .suggestions = Some(suggestions);
        Ok(self)
    }

    // Always take the host first. Collection, command admission, dispatch preparation
    // and result acceptance share this lock order. Transport runs outside both locks.
    pub(super) fn lock(&self) -> Result<(MutexGuard<'_, Host>, MutexGuard<'_, Gate>), Error> {
        let host = self.host.lock().map_err(|_| Error::Unavailable)?;
        let mut gate = self.gate.lock().map_err(|_| Error::Unavailable)?;
        gate.sync(&host);
        Ok((host, gate))
    }

    pub(super) fn set_with_clock(
        &self,
        request: ControlRequest,
        now: impl FnOnce() -> Option<Clock>,
    ) -> Result<ControlReply, Error> {
        let (mut host, mut gate) = self.lock()?;
        Ok(gate.set(&mut host, request, now().ok_or(Error::Unavailable)?))
    }
}

impl ControlHandler for Control {
    fn status(&self) -> Option<ControlStatus> {
        let (host, gate) = self.lock().ok()?;
        let heartbeat = if gate.running() {
            perception_freshness(&host, elapsed_ms(self.start)).unwrap_or_default()
        } else {
            Default::default()
        };
        Some(ControlStatus {
            revision: gate.revision,
            state: gate.state(),
            heartbeat,
        })
    }

    fn workspace_suggestions(&self, command: SuggestionCommand) -> Option<SuggestionStatus> {
        let (mut host, mut gate) = self.lock().ok()?;
        let revision = gate.revision;
        Some(gate.suggestions.as_mut()?.command(
            &mut host,
            revision,
            command,
            clock()?,
            session,
            elapsed_ms(self.start),
        ))
    }

    fn set_target(&self, request: ControlRequest) -> ControlReply {
        self.set_with_clock(request, clock)
            .unwrap_or(ControlReply::Rejected(ControlRejectReason::Unavailable))
    }
}

fn mode(host: &Host) -> ControlState {
    if host.policy().recovery().is_some() {
        return ControlState::Unavailable;
    }
    match host.policy().state() {
        LifecycleState::Running => ControlState::Running,
        LifecycleState::Paused(_) => ControlState::Paused,
        _ => ControlState::Unavailable,
    }
}

pub(super) struct Gate {
    mode: ControlState,
    lifecycle: LifecycleState,
    pub(super) revision: ControlRevision,
    pub(super) sensing_revision: ControlRevision,
    last_transition: Option<ControlRequest>,
    drained_from: Option<ControlRevision>,
    flight: Option<Flight>,
    pub(super) recent: RecentActivity,
    pub(super) suggestions: Option<Suggestions>,
    pub(super) plugins: Selection,
    pub(super) plugin_inventory: Option<Vec<cyberspine_ipc::today::PerceptionPlugin>>,
    pub(super) sensor_switches: Option<cyberspine_ipc::today::SensorSwitches>,
}

#[derive(Clone)]
pub(super) struct Flight {
    pub(super) revision: ControlRevision,
    pub(super) cancel: Cancellation,
}

impl Gate {
    pub(super) fn sync(&mut self, host: &Host) {
        let mode = mode(host);
        let lifecycle = host.policy().state();
        if mode != self.mode || lifecycle != self.lifecycle {
            self.recent.reset();
            self.mode = mode;
            self.lifecycle = lifecycle;
            self.sensing_revision = self.sensing_revision.next();
            self.invalidate();
        }
    }

    pub(super) fn update_plugins(&mut self, selection: Selection) {
        if self.plugins.foreground != selection.foreground {
            self.recent.clear_foreground();
            self.invalidate();
        }
        self.plugins = selection;
    }

    pub(super) fn has_flight(&self) -> bool {
        self.flight.is_some()
    }

    pub(super) fn invalidate(&mut self) {
        self.revision = self.revision.next();
        self.last_transition = None;
        self.drained_from = None;
        if let Some(flight) = &self.flight {
            flight.cancel.cancel();
        }
    }

    pub(super) fn state(&self) -> ControlState {
        if self.mode == ControlState::Paused && self.flight.is_some() {
            ControlState::Pausing
        } else {
            self.mode
        }
    }

    pub(super) fn running(&self) -> bool {
        self.mode == ControlState::Running
    }

    fn set(&mut self, host: &mut Host, request: ControlRequest, now: Clock) -> ControlReply {
        use ControlRejectReason::{Policy, Stale, Unavailable};
        use ControlReply::{Completed, Rejected, Waiting};
        use cyberspine_ipc::ControlTarget::{PauseFull, Resume};

        let repeats_pause =
            request.target == PauseFull && self.drained_from == Some(request.revision);
        if request.revision != self.revision
            && self.last_transition != Some(request)
            && !repeats_pause
        {
            return Rejected(Stale);
        }

        // Read the command clock under the same policy timeline as collection.
        host.refresh_policy(now);
        self.sync(host);
        if host.policy().recovery().is_some() {
            return Rejected(Policy);
        }
        if self.mode == ControlState::Unavailable {
            return Rejected(Unavailable);
        }
        if self.state() == ControlState::Pausing {
            return Waiting;
        }
        let before = self.revision;
        let was_running = self.running();
        match request.target {
            PauseFull if host.policy().state() != LifecycleState::Paused(Pause::Full) => {
                host.pause(now, Pause::Full);
            }
            Resume if !self.running() => host.resume(now),
            _ => {}
        }
        self.sync(host);
        if self.revision != before {
            self.last_transition = Some(request);
            match (was_running, self.mode) {
                (true, ControlState::Paused) => self.recent.record(now, ActivityChangeKind::Paused),
                (false, ControlState::Running) => {
                    self.recent.record(now, ActivityChangeKind::Resumed)
                }
                _ => {}
            }
        }
        match (request.target, self.state(), host.policy().state()) {
            (PauseFull, ControlState::Pausing, _) => Waiting,
            (PauseFull, ControlState::Paused, LifecycleState::Paused(Pause::Full))
            | (Resume, ControlState::Running, _) => Completed,
            _ => Rejected(Policy),
        }
    }

    pub(super) fn begin(&mut self) -> Flight {
        assert!(self.running() && self.flight.is_none());
        let flight = Flight {
            revision: self.revision,
            cancel: Cancellation::default(),
        };
        self.flight = Some(flight.clone());
        flight
    }

    pub(super) fn admits(&self, flight: &Flight) -> bool {
        self.running() && self.revision == flight.revision && !flight.cancel.is_cancelled()
    }

    pub(super) fn finish(&mut self, flight: &Flight) -> bool {
        assert!(
            self.flight
                .take()
                .is_some_and(|active| active.revision == flight.revision)
        );
        if self.mode == ControlState::Paused {
            // A repeat can confirm the same PauseFull. Resume needs the completed drain revision.
            self.drained_from = Some(self.revision);
            self.revision = self.revision.next();
        }
        self.admits(flight)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use cyberspine_agent::Agent;
    use cyberspine_ipc::{ControlTarget, PerceptionFreshness, Role, test_support::pair};
    use cyberspine_store::Store;
    use std::{thread, time::Duration};

    #[test]
    fn control_ipc_is_idempotent_and_rejects_old_state_across_switches_and_restart() {
        let now = clock().unwrap();
        let start = Instant::now();
        let fresh_control = || {
            let mut host = Host::new(now, None, Duration::ZERO, vec![]).unwrap();
            host.start(now);
            Arc::new(Control::new(Arc::new(Mutex::new(host)), start).unwrap())
        };
        let resident = fresh_control();
        let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let provider = agent.provider();
        macro_rules! exchange {
            ($resident:expr, $call:ident $(, $arg:expr)?) => {{
                let (server, client) = pair(Role::Ui).unwrap();
                let server = server.with_control_handler($resident.clone());
                thread::scope(|scope| {
                    scope.spawn(|| server.serve_one(&provider).unwrap());
                    client.$call($($arg)?).unwrap()
                })
            }};
        }
        let running = exchange!(resident, control_status);
        assert_eq!(running.state, ControlState::Running);
        assert_eq!(running.heartbeat, PerceptionFreshness::Unknown);
        let pause = ControlRequest {
            target: ControlTarget::PauseFull,
            revision: running.revision,
        };
        assert_eq!(
            exchange!(resident, set_control_target, pause),
            ControlReply::Completed
        );
        let paused = exchange!(resident, control_status);
        assert_eq!(paused.state, ControlState::Paused);
        assert_ne!(paused.revision, running.revision);
        assert_eq!(
            exchange!(resident, set_control_target, pause),
            ControlReply::Completed
        );
        assert_eq!(exchange!(resident, control_status), paused);

        let resume = ControlRequest {
            target: ControlTarget::Resume,
            revision: paused.revision,
        };
        assert_eq!(
            exchange!(resident, set_control_target, resume),
            ControlReply::Completed
        );
        assert_eq!(
            exchange!(resident, set_control_target, resume),
            ControlReply::Completed
        );
        let stale = ControlReply::Rejected(ControlRejectReason::Stale);
        assert_eq!(exchange!(resident, set_control_target, pause), stale);
        let reads = super::super::overview::Reads {
            control: resident.clone(),
            timeline: None,
            start: Instant::now(),
        };
        use cyberspine_ipc::today::TodayActivityProvider as _;
        let overview = reads.overview_activity().unwrap();
        assert_eq!(overview.recording, ControlState::Running);
        assert!(overview.foreground.is_none());
        assert!(overview.distribution.is_none());
        assert_eq!(
            overview
                .changes
                .into_iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>(),
            [ActivityChangeKind::Resumed, ActivityChangeKind::Paused]
        );

        let restarted = fresh_control();
        assert_eq!(
            exchange!(restarted, control_status).state,
            ControlState::Running
        );
        assert_eq!(exchange!(restarted, set_control_target, pause), stale);
        assert_eq!(exchange!(restarted, set_control_target, resume), stale);

        let active = exchange!(resident, control_status);
        let rollback = Clock {
            unix_ms: now.unix_ms - 1,
            ..now
        };
        let command = ControlRequest {
            target: ControlTarget::PauseFull,
            revision: active.revision,
        };
        assert_eq!(
            resident.set_with_clock(command, || Some(rollback)).unwrap(),
            ControlReply::Rejected(ControlRejectReason::Policy)
        );
        let recovery = exchange!(resident, control_status);
        assert_eq!(recovery.state, ControlState::Unavailable);
        assert_eq!(
            exchange!(
                resident,
                set_control_target,
                ControlRequest {
                    target: ControlTarget::Resume,
                    revision: recovery.revision,
                }
            ),
            ControlReply::Rejected(ControlRejectReason::Policy)
        );
    }
}
