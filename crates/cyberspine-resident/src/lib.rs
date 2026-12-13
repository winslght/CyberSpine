//! Deterministic resident policy. The host supplies time and performs all I/O.
#![forbid(unsafe_code)]

pub mod daily_activity;
pub mod governor;
mod restart;
pub use restart::{LifecycleSnapshot, RestartPolicy};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub unix_ms: i64,
    /// Prefer Clock::sample. Zero means known UTC. i16::MIN is reserved for unknown.
    pub offset_minutes_east: i16,
}

/// Resolve for this instant on every command. Never reuse a previous offset.
pub trait LocalOffsetProvider {
    fn minutes_east(&self, unix_ms: i64) -> Option<i16>;
}

pub struct FixedOffset(pub i16);

impl LocalOffsetProvider for FixedOffset {
    fn minutes_east(&self, _: i64) -> Option<i16> {
        Some(self.0)
    }
}

/// Unverified Windows placeholder. No OS lookup until an adapter is validated.
pub struct WindowsOffsetStub;

impl LocalOffsetProvider for WindowsOffsetStub {
    fn minutes_east(&self, _: i64) -> Option<i16> {
        None
    }
}

impl Clock {
    // Preserve the existing integer Clock API for hosts with known offsets.
    const UNKNOWN: i16 = i16::MIN;

    pub fn sample(unix_ms: i64, provider: &dyn LocalOffsetProvider) -> Self {
        Self {
            unix_ms,
            offset_minutes_east: provider.minutes_east(unix_ms).unwrap_or(Self::UNKNOWN),
        }
    }

    pub fn valid_offset(self) -> bool {
        (-1439..=1439).contains(&self.offset_minutes_east)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuietHours {
    start: u16,
    end: u16,
}

impl QuietHours {
    /// Minutes since midnight. The independent host window always uses local time.
    pub fn new(start: u16, end: u16) -> Option<Self> {
        (start < 1440 && end < 1440 && start != end).then_some(Self { start, end })
    }

    fn contains(self, unix_ms: i64, offset_minutes_east: i16) -> bool {
        let local =
            (unix_ms.div_euclid(60_000) + i64::from(offset_minutes_east)).rem_euclid(1440) as u16;
        if self.start < self.end {
            (self.start..self.end).contains(&local)
        } else {
            local >= self.start || local < self.end
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Unlocked,
    Locked,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobAdmission {
    Inactive,
    Paused,
    SessionBlocked,
    Quiet,
    Open,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pause {
    Sensing,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Starting,
    Running,
    Paused(Pause),
    Draining,
    Stopped,
}

/// Adapter must distinguish a verified first launch from unreadable storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    FirstLaunch,
    Verified {
        pause: Option<Pause>,
        last_unix_ms: i64,
    },
    Unknown,
    Corrupt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryEvent {
    UnknownState,
    CorruptState,
    ClockRollback,
    InvalidOffset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartItem {
    Ledger,
    Cooldown,
    PendingApproval { expires_at_ms: i64 },
    InFlightTopBrainPlan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Retain,
    RequireReview,
    Expire,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SourceId {
    SessionLock,
    ForegroundApp,
    IdleTime,
    Power,
    CpuLoad,
    MemoryLoad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Observed,
    TemporarilyUnavailable,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceStatus {
    pub id: SourceId,
    pub enabled: bool,
    pub health: Health,
    pub changed_at_ms: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    pub idle_tick: Duration,
    pub local_model_burst: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conditions {
    pub on_battery: bool,
    pub fan_noise: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Start(Startup),
    Tick,
    Pause(Pause),
    Resume,
    AcknowledgeRecovery,
    SetEnabled(SourceId, bool),
    Report(SourceId, Health),
    Shutdown,
    /// Host reports the number of unfinished operations including audit writes.
    DrainProgress(usize),
}

pub enum SettingsWindow {
    Local(QuietHours),
    LegacyUtc(QuietHours),
}

pub struct Resident {
    governor: governor::Governor,
    state: State,
    recovery: Option<RecoveryEvent>,
    high_water_ms: Option<i64>,
    hours: Option<QuietHours>,
    settings_hours: Option<SettingsWindow>,
    quiet: bool,
    sources: BTreeMap<SourceId, SourceStatus>,
}

impl Resident {
    pub fn new(hours: Option<QuietHours>) -> Self {
        Self {
            governor: governor::Governor::default(),
            state: State::Starting,
            recovery: None,
            high_water_ms: None,
            hours,
            settings_hours: None,
            quiet: true,
            sources: BTreeMap::new(),
        }
    }

    /// Preserve the independent host window. Fail closed until the next command.
    pub fn set_settings_hours(&mut self, hours: SettingsWindow) {
        self.settings_hours = Some(hours);
        self.quiet = true;
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn recovery(&self) -> Option<RecoveryEvent> {
        self.recovery
    }

    pub fn high_water_ms(&self) -> Option<i64> {
        self.high_water_ms
    }

    pub fn classify(&self, item: RestartItem) -> Disposition {
        match item {
            RestartItem::Ledger | RestartItem::Cooldown => Disposition::Retain,
            RestartItem::PendingApproval { expires_at_ms }
                if self.recovery.is_none()
                    && matches!(self.state, State::Running | State::Paused(_))
                    && self.high_water_ms.is_some_and(|now| now < expires_at_ms) =>
            {
                Disposition::RequireReview
            }
            _ => Disposition::Expire,
        }
    }

    pub fn quiet(&self) -> bool {
        self.quiet
    }

    /// Evaluate a fresh session observation against the latest resident tick.
    pub fn job_admission(&self, session: Session) -> JobAdmission {
        match self.state {
            _ if self.recovery.is_some() => JobAdmission::Inactive,
            State::Starting | State::Draining | State::Stopped => JobAdmission::Inactive,
            State::Paused(_) => JobAdmission::Paused,
            State::Running if session != Session::Unlocked => JobAdmission::SessionBlocked,
            State::Running if self.quiet => JobAdmission::Quiet,
            State::Running => JobAdmission::Open,
        }
    }

    pub fn may_collect(&self, id: SourceId) -> bool {
        self.state == State::Running && self.enabled(id)
    }

    pub fn enabled(&self, id: SourceId) -> bool {
        self.sources.get(&id).is_some_and(|s| s.enabled)
    }

    pub fn snapshot(&self) -> Vec<SourceStatus> {
        self.sources.values().copied().collect()
    }

    pub fn budget(&self, mut limits: Budget, conditions: Conditions) -> Budget {
        if !matches!(self.state, State::Running | State::Paused(Pause::Sensing)) {
            return Budget::default();
        }
        if let Some(caps) = self.governor.model_caps {
            limits.local_model_burst = if caps.calls_per_minute == 0 || caps.generated_tokens == 0 {
                Duration::ZERO
            } else {
                limits.local_model_burst.min(caps.timeout)
            };
        }
        if self.quiet || conditions.on_battery || conditions.fan_noise {
            limits.local_model_burst = Duration::ZERO;
        }
        limits
    }

    fn set_enabled(&mut self, id: SourceId, enabled: bool, now: i64) {
        if self.sources.get(&id).is_none_or(|s| s.enabled != enabled) {
            let health = if enabled {
                Health::TemporarilyUnavailable
            } else {
                Health::Unavailable
            };
            self.sources.insert(
                id,
                SourceStatus {
                    id,
                    enabled,
                    health,
                    changed_at_ms: now,
                },
            );
        }
    }

    /// Apply one command at the injected instant. Invalid transitions are inert.
    /// Faults latch recovery. Disabling a source and draining remain possible.
    #[must_use]
    pub fn apply(&mut self, clock: Clock, command: Command) -> Option<RecoveryEvent> {
        use Command::*;
        if self.state == State::Stopped {
            return None;
        }
        let mut fault = None;
        if self.state == State::Starting
            && let Start(input) = command
        {
            match input {
                Startup::FirstLaunch => self.state = State::Running,
                Startup::Verified {
                    pause,
                    last_unix_ms,
                } => {
                    self.high_water_ms = Some(
                        self.high_water_ms
                            .map_or(last_unix_ms, |prior| prior.max(last_unix_ms)),
                    );
                    self.state = pause.map_or(State::Running, State::Paused);
                }
                Startup::Unknown => fault = Some(RecoveryEvent::UnknownState),
                Startup::Corrupt => fault = Some(RecoveryEvent::CorruptState),
            }
            if input != Startup::FirstLaunch {
                let now = clock.unix_ms;
                self.governor
                    .on_restart(self.high_water_ms.map_or(now, |prior| prior.max(now)));
            }
        }

        let now = clock.unix_ms;
        if self.high_water_ms.is_some_and(|previous| now < previous) {
            fault = Some(RecoveryEvent::ClockRollback);
        } else {
            self.high_water_ms = Some(now);
        }
        if clock.offset_minutes_east != Clock::UNKNOWN && !clock.valid_offset() {
            fault.get_or_insert(RecoveryEvent::InvalidOffset);
        }
        if let Some(event) = fault {
            self.quiet = true;
            self.recovery = Some(event);
            if self.state != State::Draining {
                self.state = State::Paused(crate::Pause::Full);
            }
        } else {
            let offset = clock.offset_minutes_east;
            self.quiet = offset == Clock::UNKNOWN
                || self.hours.is_some_and(|hours| hours.contains(now, offset))
                || self
                    .settings_hours
                    .as_ref()
                    .is_some_and(|window| match window {
                        SettingsWindow::Local(hours) => hours.contains(now, offset),
                        SettingsWindow::LegacyUtc(hours) => hours.contains(now, 0),
                    });
        }
        match (self.state, command) {
            (State::Draining, DrainProgress(0)) => self.state = State::Stopped,
            (State::Draining, _) => {}
            (_, Shutdown) => self.state = State::Draining,
            (State::Starting, _) => {}
            (_, SetEnabled(id, enabled)) if !enabled || self.recovery.is_none() => {
                self.set_enabled(id, enabled, self.high_water_ms.unwrap_or(now));
            }
            (_, _) if fault.is_some() => {}
            (_, AcknowledgeRecovery) => self.recovery = None,
            (_, _) if self.recovery.is_some() => {}
            (_, Pause(mode)) => self.state = State::Paused(mode),
            (State::Paused(_), Resume) => self.state = State::Running,
            (_, Report(id, health)) if self.may_collect(id) => {
                if let Some(status) = self.sources.get_mut(&id)
                    && status.health != health
                {
                    status.health = health;
                    status.changed_at_ms = now;
                }
            }
            _ => {}
        }
        fault
    }
}
