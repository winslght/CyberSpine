//! Rule-first quiet or escalation advice for an otherwise eligible wake candidate.

use super::context::BATTERY_MIN_CONFIDENCE_MILLI;
use super::{
    Activity, CoarseContext, CoarseDecision, Connectivity, Power, SessionLock, WakeReason,
};
use crate::Error;
use cyberspine_core::TimestampMs;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdlePeriod {
    /// Active or idle below the coarse gate's long-idle threshold.
    BelowLongIdle,
    LongIdle,
    Unknown,
}

/// A bounded coarse reading, valid on `[observed_at_ms, valid_until_ms)`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimedReading<T> {
    pub value: T,
    pub observed_at_ms: TimestampMs,
    pub valid_until_ms: TimestampMs,
}

/// Concurrent candidates for each category. Callers remove superseded readings.
/// Disabled sensors supply an empty slice. Inputs contain only coarse categories.
#[derive(Clone, Copy, Debug, Default)]
pub struct CoarseReadings<'a> {
    pub wifi: &'a [TimedReading<Connectivity>],
    pub power: &'a [TimedReading<Power>],
    pub idle: &'a [TimedReading<IdlePeriod>],
    pub session_lock: &'a [TimedReading<SessionLock>],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reading<T> {
    Current(T),
    /// No usable reading, including a current explicit unknown.
    Unknown,
    /// Only expired known readings remain.
    Stale,
    /// Current known readings disagree.
    Conflicting,
}

impl<T: Copy> Reading<T> {
    fn or(self, fallback: T) -> T {
        match self {
            Self::Current(value) => value,
            _ => fallback,
        }
    }
}

fn resolve<T: Copy + Eq>(readings: &[TimedReading<T>], now: TimestampMs, unknown: T) -> Reading<T> {
    let mut known = None;
    let mut has_current = false;
    let mut has_expired_known = false;
    for reading in readings {
        if reading.observed_at_ms > now || reading.valid_until_ms <= reading.observed_at_ms {
            continue;
        }
        if now >= reading.valid_until_ms {
            has_expired_known |= reading.value != unknown;
            continue;
        }
        has_current = true;
        if reading.value != unknown {
            if known.is_some_and(|value| value != reading.value) {
                return Reading::Conflicting;
            }
            known = Some(reading.value);
        }
    }
    match known {
        Some(value) => Reading::Current(value),
        None if !has_current && has_expired_known => Reading::Stale,
        None => Reading::Unknown,
    }
}

/// The entire provider input. Timestamps, identifiers and raw fact payloads stay local.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Residue {
    pub wifi: Reading<Connectivity>,
    pub power: Reading<Power>,
    pub idle: Reading<IdlePeriod>,
    pub session_lock: Reading<SessionLock>,
    pub urgent: bool,
    pub below_battery_threshold: bool,
}

impl Residue {
    fn context_with(self, fallback: CoarseContext) -> CoarseContext {
        let activity = match self.idle {
            Reading::Current(IdlePeriod::BelowLongIdle) => Activity::Active,
            Reading::Current(IdlePeriod::LongIdle) => Activity::Idle { long: true },
            _ => fallback.activity,
        };
        CoarseContext {
            activity,
            connectivity: self.wifi.or(fallback.connectivity),
            power: self.power.or(fallback.power),
            session_lock: self.session_lock.or(fallback.session_lock),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WakeRule {
    Decided(CoarseDecision, WakeReason),
    Residue(Residue),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WakeAdvice {
    Quiet,
    Escalate,
}

/// Local model boundary. The provider returns advice for caller checks.
pub trait ResidueProvider {
    fn advise(&mut self, residue: Residue) -> Result<WakeAdvice, Error>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WakeAssessment {
    Rule(CoarseDecision, WakeReason),
    ModelAdvice(WakeAdvice, Residue),
}

impl CoarseReadings<'_> {
    /// Classify an otherwise eligible wake candidate at the supplied Unix time.
    /// Use trusted urgency and the candidate's confidence (0–1,000).
    /// Residue exists only when filling unresolved categories could change quiet
    /// versus escalation. An established blocker decides quiet even with other gaps.
    pub fn classify(self, now: TimestampMs, urgent: bool, confidence_milli: u16) -> WakeRule {
        let residue = Residue {
            wifi: resolve(self.wifi, now, Connectivity::Unknown),
            power: resolve(self.power, now, Power::Unknown),
            idle: resolve(self.idle, now, IdlePeriod::Unknown),
            session_lock: resolve(self.session_lock, now, SessionLock::Unknown),
            urgent,
            below_battery_threshold: confidence_milli < BATTERY_MIN_CONFIDENCE_MILLI,
        };

        // The existing blockers are disjunctive. Check once with unresolved
        // categories clear, then with each unresolved category blocking if applicable.
        if let Some((decision, reason)) = residue
            .context_with(CoarseContext::default())
            .blocking_rule(urgent, confidence_milli)
        {
            return WakeRule::Decided(decision, reason);
        }
        let blocking = CoarseContext {
            activity: Activity::Idle { long: true },
            connectivity: Connectivity::Offline,
            power: Power::Battery,
            session_lock: SessionLock::Locked,
        };
        if residue
            .context_with(blocking)
            .blocking_rule(urgent, confidence_milli)
            .is_some()
        {
            WakeRule::Residue(residue)
        } else {
            WakeRule::Decided(
                CoarseDecision::AllowEscalation,
                WakeReason::CoarseContextClear,
            )
        }
    }

    /// Call the provider exactly once for residue. Provider errors propagate to the caller.
    pub fn assess(
        self,
        now: TimestampMs,
        urgent: bool,
        confidence_milli: u16,
        provider: &mut dyn ResidueProvider,
    ) -> Result<WakeAssessment, Error> {
        match self.classify(now, urgent, confidence_milli) {
            WakeRule::Decided(decision, reason) => Ok(WakeAssessment::Rule(decision, reason)),
            WakeRule::Residue(residue) => provider
                .advise(residue)
                .map(|advice| WakeAssessment::ModelAdvice(advice, residue)),
        }
    }
}
