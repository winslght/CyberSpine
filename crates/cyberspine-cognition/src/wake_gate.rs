//! Desktop wake scheduling from a separate, payload-free signal.

use cyberspine_core::{Availability, Fact, PrivacyLevel, TimestampMs};

mod context;
pub mod dispatcher;
mod explanation;
pub mod residue;
pub mod situation;
use WakeReason::*;
pub use context::{Activity, CoarseContext, CoarseDecision, Connectivity, Power, SessionLock};
pub use explanation::{CoalescedCount, WakeExplanation, WakeReason};

const BUCKET_DWELL_MS: TimestampMs = 5_000;
const IDLE_INTERVAL_MS: TimestampMs = 60_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Bucket {
    Active,
    Idle,
    Away,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DesktopSignals {
    idle: Option<Bucket>,
    foreground_change: bool,
}

impl DesktopSignals {
    /// Supply the current idle fact and, at most once, a newly delivered
    /// foreground observation. Use Unix time to check observation validity.
    /// A disabled sensor or invalidated current reading should be passed as None.
    pub fn from_facts(
        now: TimestampMs,
        idle: Option<&Fact>,
        foreground_change: Option<&Fact>,
    ) -> Self {
        let current = |fact: &Fact| fact.observed_at_ms <= now && !fact.is_expired_at(now);
        let idle = idle
            .filter(|fact| {
                fact.kind == "idle_state"
                    && fact.privacy == PrivacyLevel::Internal
                    && fact.availability == Availability::Observed
                    && current(fact)
            })
            .and_then(|fact| match fact.payload.get("bucket")?.as_str()? {
                "active" => Some(Bucket::Active),
                "idle" => Some(Bucket::Idle),
                "away" => Some(Bucket::Away),
                _ => None,
            });
        let foreground_change = foreground_change.is_some_and(|fact| {
            fact.kind == "foreground_app"
                && fact.availability == Availability::Observed
                && current(fact)
        });
        Self {
            idle,
            foreground_change,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WakeRequest {
    None,
    NonUrgent,
    Urgent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WakeDecision {
    /// Follow the existing schedule and escalation checks.
    Legacy,
    Quiet,
    Suppressed,
    /// Permit one evaluation with current evidence.
    Reevaluate {
        coalesced: u16,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WakeGate {
    stable: Option<Bucket>,
    candidate: Option<(Bucket, TimestampMs)>,
    last_idle_wake_ms: Option<TimestampMs>,
    pending: u16,
}

impl WakeGate {
    pub fn step(
        &mut self,
        now: TimestampMs,
        signals: DesktopSignals,
        request: WakeRequest,
    ) -> WakeDecision {
        self.step_explained(now, signals, request).0
    }

    /// Advance the gate once and return the decision and its payload-free explanation.
    pub fn step_explained(
        &mut self,
        now: TimestampMs,
        signals: DesktopSignals,
        request: WakeRequest,
    ) -> (WakeDecision, WakeExplanation) {
        let (next, decision, explanation) = decide_explained(*self, now, signals, request);
        *self = next;
        (decision, explanation)
    }
}

/// Pure transition. Supply nondecreasing monotonic milliseconds for this gate.
pub fn decide(
    gate: WakeGate,
    now: TimestampMs,
    signals: DesktopSignals,
    request: WakeRequest,
) -> (WakeGate, WakeDecision) {
    let (next, decision, _) = decide_explained(gate, now, signals, request);
    (next, decision)
}

/// Pure transition with a payload-free explanation. Use nondecreasing monotonic milliseconds.
pub fn decide_explained(
    mut gate: WakeGate,
    now: TimestampMs,
    signals: DesktopSignals,
    request: WakeRequest,
) -> (WakeGate, WakeDecision, WakeExplanation) {
    let Some(observed) = signals.idle else {
        gate.stable = None;
        gate.candidate = None;
        gate.pending = 0;
        return (
            gate,
            WakeDecision::Legacy,
            WakeExplanation::new(IdleStateUnavailable, 0),
        );
    };

    match gate.stable {
        None => gate.stable = Some(observed),
        Some(stable) if stable == observed => gate.candidate = None,
        Some(_) => match gate.candidate {
            Some((bucket, since)) if bucket == observed => {
                if now.saturating_sub(since) >= BUCKET_DWELL_MS {
                    gate.stable = Some(observed);
                    gate.candidate = None;
                }
            }
            _ => gate.candidate = Some((observed, now)),
        },
    }

    if request == WakeRequest::Urgent {
        return (
            gate,
            WakeDecision::Legacy,
            WakeExplanation::new(UrgentRequest, 0),
        );
    }

    let foreground_wake = observed == Bucket::Active && signals.foreground_change;
    let requested = request == WakeRequest::NonUrgent || foreground_wake;
    let (decision, reason) = match gate.stable {
        Some(Bucket::Active) if foreground_wake || gate.pending != 0 => {
            let coalesced = std::mem::take(&mut gate.pending);
            let reason = if coalesced == 0 {
                ForegroundChanged
            } else {
                ActiveWithDeferredRequests
            };
            (WakeDecision::Reevaluate { coalesced }, reason)
        }
        Some(Bucket::Idle)
            if request == WakeRequest::NonUrgent
                && gate
                    .last_idle_wake_ms
                    .is_none_or(|at| now.saturating_sub(at) >= IDLE_INTERVAL_MS) =>
        {
            gate.last_idle_wake_ms = Some(now);
            (
                WakeDecision::Reevaluate {
                    coalesced: std::mem::take(&mut gate.pending),
                },
                IdleIntervalReady,
            )
        }
        Some(bucket @ (Bucket::Idle | Bucket::Away)) if requested => {
            gate.pending = gate.pending.saturating_add(1);
            let reason = match bucket {
                Bucket::Idle if request == WakeRequest::NonUrgent => IdleRateLimited,
                Bucket::Idle => IdleForegroundDeferred,
                _ => AwayDeferred,
            };
            (WakeDecision::Suppressed, reason)
        }
        _ if request == WakeRequest::NonUrgent => (WakeDecision::Legacy, ScheduledRequest),
        _ => (WakeDecision::Quiet, NoWakeRequested),
    };
    let coalesced = match decision {
        WakeDecision::Reevaluate { coalesced } => coalesced,
        WakeDecision::Suppressed => gate.pending,
        _ => 0,
    };
    (gate, decision, WakeExplanation::new(reason, coalesced))
}

#[cfg(test)]
mod tests;
