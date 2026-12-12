//! Process-local admission only. The host supplies fresh facts and must enforce
//! both the reserved token ceiling (input + output) and a runtime deadline.
//! A reflex escalation never authorizes inference or a local action.
use super::{Clock, Command, JobAdmission, QuietHours, RecoveryEvent, Resident, Session};
use std::collections::VecDeque;
use std::num::{NonZeroU16, NonZeroU32};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading<T> {
    Observed(T),
    TemporarilyUnavailable,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thermal {
    Cool,
    Elevated,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Noise {
    Quiet,
    Loud,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Active,
}

/// Supplied by trusted resident observations, never by the wake requester.
/// Disabled or stale sources must be passed as missing readings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeFacts {
    pub session: Session,
    pub thermal: Reading<Thermal>,
    pub noise: Reading<Noise>,
    pub activity: Reading<Activity>,
    pub on_battery: Reading<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeLimits {
    pub wakes_per_minute: NonZeroU16,
    pub tokens_per_minute: NonZeroU32,
    /// After this many wakes, require a full cooldown. A gap of at
    /// least cooldown_ms also starts a fresh burst.
    pub burst: NonZeroU16,
    pub cooldown_ms: NonZeroU32,
}

impl Default for WakeLimits {
    fn default() -> Self {
        Self {
            wakes_per_minute: NonZeroU16::new(3).unwrap(),
            tokens_per_minute: NonZeroU32::new(512).unwrap(),
            burst: NonZeroU16::new(2).unwrap(),
            cooldown_ms: NonZeroU32::new(30_000).unwrap(),
        }
    }
}

/// Claimed urgency is advisory only. There is no caller-supplied reflex flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Urgency {
    Routine,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeOrigin {
    Advisory(Urgency),
    Model(Urgency),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denial {
    ClockRollback,
    InvalidOffset,
    Inactive,
    Paused,
    SessionBlocked,
    QuietHours,
    ThermalUnknown,
    TooHot,
    NoiseUnknown,
    TooLoud,
    ActivityUnknown,
    UserActive,
    PowerUnknown,
    OnBattery,
    Coalesced,
    Cooldown,
    RestartCooldown,
    WakeLimit,
    TokenLimit,
    NoCriticalReflex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum WakeDecision {
    AdmitWithinBudget,
    Deny(Denial),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ReflexDecision {
    EscalateCriticalHeat,
    Deny(Denial),
}

#[derive(Default)]
pub(super) struct Governor {
    limits: WakeLimits,
    pub(super) model_caps: Option<ModelCaps>,
    // At most wakes_per_minute entries. Denials never enqueue work.
    reservations: VecDeque<(i64, u32)>,
    tokens: u32,
    restart_at: Option<i64>,
    last_wake: Option<i64>,
    burst_count: u16,
    heat_reported: bool,
}

#[derive(Clone, Copy)]
pub struct ModelCaps {
    pub calls_per_minute: u32,
    pub generated_tokens: u32,
    pub timeout: std::time::Duration,
}

impl Resident {
    /// Reconfiguration never resets outstanding reservations or cooldowns.
    pub fn set_model_caps(&mut self, caps: ModelCaps) {
        self.governor.model_caps = Some(caps);
    }

    /// Charge an already scheduled synchronous cognition pass. This cannot
    /// authorize a wake. Wake requests still require fresh WakeFacts.
    pub fn reserve_inference(&mut self, clock: Clock) -> Option<ModelCaps> {
        let caps = self.governor.model_caps?;
        if self.apply(clock, Command::Tick).is_some()
            || self.state() != super::State::Running
            || self.quiet()
            || caps.timeout.is_zero()
            || caps.generated_tokens == 0
        {
            return None;
        }
        self.governor
            .reserve(clock.unix_ms, caps.generated_tokens)
            .ok()?;
        Some(caps)
    }

    pub fn with_wake_limits(hours: Option<QuietHours>, limits: WakeLimits) -> Self {
        let mut resident = Self::new(hours);
        resident.governor.limits = limits;
        resident
    }

    fn admission_tick(&mut self, clock: Clock, session: Session) -> Result<JobAdmission, Denial> {
        match self.apply(clock, Command::Tick) {
            Some(RecoveryEvent::ClockRollback) => return Err(Denial::ClockRollback),
            Some(RecoveryEvent::InvalidOffset) => return Err(Denial::InvalidOffset),
            _ => {}
        }
        match self.job_admission(session) {
            JobAdmission::Inactive => Err(Denial::Inactive),
            JobAdmission::Paused => Err(Denial::Paused),
            JobAdmission::SessionBlocked => Err(Denial::SessionBlocked),
            gate => Ok(gate),
        }
    }

    /// Charge the entire reservation on admission, even if inference fails.
    /// All advisory and model requests share one budget regardless of urgency.
    pub fn request_wake(
        &mut self,
        clock: Clock,
        facts: WakeFacts,
        _origin: WakeOrigin,
        tokens: NonZeroU32,
    ) -> WakeDecision {
        let result = self.admission_tick(clock, facts.session).and_then(|gate| {
            if gate == JobAdmission::Quiet {
                return Err(Denial::QuietHours);
            }
            facts.check()?;
            self.governor.reserve(clock.unix_ms, tokens.get())
        });
        match result {
            Ok(()) => WakeDecision::AdmitWithinBudget,
            Err(reason) => WakeDecision::Deny(reason),
        }
    }

    /// Resident-only deterministic rule. One escalation per observed critical
    /// episode, even during quiet hours or activity. Missing data cannot rearm it.
    pub fn check_heat_reflex(
        &mut self,
        clock: Clock,
        session: Session,
        thermal: Reading<Thermal>,
    ) -> ReflexDecision {
        if let Err(reason) = self.admission_tick(clock, session) {
            return ReflexDecision::Deny(reason);
        }
        match thermal {
            Reading::Observed(Thermal::Critical) => {
                if self.governor.heat_reported {
                    return ReflexDecision::Deny(Denial::Coalesced);
                }
                self.governor.heat_reported = true;
                ReflexDecision::EscalateCriticalHeat
            }
            Reading::Observed(_) => {
                self.governor.heat_reported = false;
                ReflexDecision::Deny(Denial::NoCriticalReflex)
            }
            _ => ReflexDecision::Deny(Denial::ThermalUnknown),
        }
    }
}

impl<T> Reading<T> {
    fn require(self, missing: Denial) -> Result<T, Denial> {
        match self {
            Self::Observed(value) => Ok(value),
            Self::TemporarilyUnavailable | Self::Unavailable => Err(missing),
        }
    }
}

impl WakeFacts {
    fn check(self) -> Result<(), Denial> {
        if self.thermal.require(Denial::ThermalUnknown)? != Thermal::Cool {
            return Err(Denial::TooHot);
        }
        if self.noise.require(Denial::NoiseUnknown)? != Noise::Quiet {
            return Err(Denial::TooLoud);
        }
        if self.activity.require(Denial::ActivityUnknown)? != Activity::Idle {
            return Err(Denial::UserActive);
        }
        if self.on_battery.require(Denial::PowerUnknown)? {
            return Err(Denial::OnBattery);
        }
        Ok(())
    }
}

impl Governor {
    // The lifecycle snapshot contains no reservations. A restart must not
    // refill the rolling window or shorten a longer configured cooldown.
    pub(super) fn on_restart(&mut self, now: i64) {
        self.restart_at = Some(now);
    }

    fn reserve(&mut self, now: i64, tokens: u32) -> Result<(), Denial> {
        // Resident has checked the high-water mark. Compare elapsed times
        // rather than computing deadlines that can overflow at i64::MAX.
        if let Some(start) = self.restart_at {
            if now.abs_diff(start) < u64::from(self.limits.cooldown_ms.get()).max(60_000) {
                return Err(Denial::RestartCooldown);
            }
            self.restart_at = None;
        }
        if let Some(last) = self.last_wake {
            let gap = now.abs_diff(last);
            if gap == 0 {
                return Err(Denial::Coalesced);
            }
            if gap >= u64::from(self.limits.cooldown_ms.get()) {
                self.burst_count = 0;
            } else if self.burst_count >= self.limits.burst.get() {
                return Err(Denial::Cooldown);
            }
        }
        while let Some(&(at, cost)) = self.reservations.front() {
            if now.abs_diff(at) < 60_000 {
                break;
            }
            self.tokens -= cost;
            self.reservations.pop_front();
        }
        if self.reservations.len() >= usize::from(self.limits.wakes_per_minute.get())
            || self
                .model_caps
                .is_some_and(|caps| self.reservations.len() >= caps.calls_per_minute as usize)
        {
            return Err(Denial::WakeLimit);
        }
        if tokens > self.limits.tokens_per_minute.get() - self.tokens {
            return Err(Denial::TokenLimit);
        }
        self.reservations.push_back((now, tokens));
        self.tokens += tokens;
        self.last_wake = Some(now);
        self.burst_count += 1;
        Ok(())
    }
}
