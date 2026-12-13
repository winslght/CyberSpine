use super::{WakeExplanation, WakeReason};
use std::time::Duration;

const LONG_IDLE: Duration = Duration::from_secs(30 * 60);
// The regular loop has no minimum confidence. One notch is 100 thousandths.
pub(super) const BATTERY_MIN_CONFIDENCE_MILLI: u16 = 100;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Activity {
    Active,
    Idle {
        long: bool,
    },
    Locked,
    #[default]
    Unknown,
    /// The caller supplied an unknown or unrecognized idle bucket.
    IdleBucketUnknown,
}

impl Activity {
    /// Convert the caller's current coarse idle fact value.
    pub fn from_idle_bucket(bucket: &str) -> Self {
        match bucket {
            "active" => Self::Active,
            "1-5m" | "5-30m" => Self::Idle { long: false },
            "30m+" => Self::Idle { long: true },
            _ => Self::IdleBucketUnknown,
        }
    }

    /// Bucket a known idle duration without retaining the duration.
    pub fn idle_for(duration: Duration) -> Self {
        Self::Idle {
            long: duration >= LONG_IDLE,
        }
    }
}

/// The caller's coarse session-lock observation. Missing observations are unknown.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SessionLock {
    Locked,
    Unlocked,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Connectivity {
    Online,
    Offline,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Power {
    Ac,
    Battery,
    #[default]
    Unknown,
}

/// Current coarse observations supplied by the caller. Default means all unknown.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CoarseContext {
    pub activity: Activity,
    pub session_lock: SessionLock,
    pub connectivity: Connectivity,
    pub power: Power,
}

/// The coarse-context check for an otherwise eligible escalation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoarseDecision {
    /// Coarse context allows the escalation to proceed to the caller's next check.
    AllowEscalation,
    Suppress,
    Defer,
}

impl CoarseContext {
    /// Decide from current coarse observations and the candidate's confidence (0–1,000).
    /// A known lock always suppresses. Trusted urgency bypasses long-idle suppression.
    /// An unknown session reports its own reason when the other checks allow escalation.
    /// An unknown idle bucket preserves the fallback decision and explains any suppression.
    #[must_use]
    pub fn decide_escalation(
        self,
        urgent: bool,
        confidence_milli: u16,
    ) -> (CoarseDecision, WakeReason) {
        if let Some((decision, reason)) = self.blocking_rule(urgent, confidence_milli) {
            let reason = match reason {
                WakeReason::OfflineDeferred | WakeReason::BatteryThreshold => {
                    self.idle_fallback_reason().unwrap_or(reason)
                }
                _ => reason,
            };
            return (decision, reason);
        }
        let reason = if self.session_lock == SessionLock::Unknown {
            WakeReason::SessionLockUnknown
        } else {
            WakeReason::CoarseContextClear
        };
        (CoarseDecision::AllowEscalation, reason)
    }

    pub(super) fn blocking_rule(
        self,
        urgent: bool,
        confidence_milli: u16,
    ) -> Option<(CoarseDecision, WakeReason)> {
        use CoarseDecision::{Defer, Suppress};

        match self {
            Self {
                session_lock: SessionLock::Locked,
                ..
            }
            | Self {
                activity: Activity::Locked,
                ..
            } => Some((Suppress, WakeReason::LockedSuppressed)),
            Self {
                activity: Activity::Idle { long: true },
                ..
            } if !urgent => Some((Suppress, WakeReason::LongIdleSuppressed)),
            Self {
                connectivity: Connectivity::Offline,
                ..
            } => Some((Defer, WakeReason::OfflineDeferred)),
            Self {
                power: Power::Battery,
                ..
            } if confidence_milli < BATTERY_MIN_CONFIDENCE_MILLI => {
                Some((Suppress, WakeReason::BatteryThreshold))
            }
            _ => None,
        }
    }

    pub(crate) fn idle_fallback_reason(self) -> Option<WakeReason> {
        (self.activity == Activity::IdleBucketUnknown && self.session_lock != SessionLock::Locked)
            .then_some(WakeReason::IdleBucketUnknown)
    }

    pub(crate) fn escalation_check(
        self,
        urgent: bool,
        confidence_milli: u16,
    ) -> (CoarseDecision, Option<WakeExplanation>) {
        let (decision, reason) = self.decide_escalation(urgent, confidence_milli);
        let explanation =
            (reason != WakeReason::CoarseContextClear).then(|| WakeExplanation::new(reason, 0));
        (decision, explanation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wake_gate::CoalescedCount;

    #[test]
    fn context_uses_known_facts_and_fixed_reasons() {
        let unknown = CoarseContext::default();
        let locked = CoarseContext {
            session_lock: SessionLock::Locked,
            ..unknown
        };
        let short_idle = CoarseContext {
            activity: Activity::idle_for(LONG_IDLE - Duration::from_millis(1)),
            ..unknown
        };
        let long_idle = CoarseContext {
            activity: Activity::idle_for(LONG_IDLE),
            ..unknown
        };
        let battery = CoarseContext {
            power: Power::Battery,
            ..unknown
        };
        let ac = CoarseContext {
            activity: Activity::Active,
            session_lock: SessionLock::Unlocked,
            connectivity: Connectivity::Online,
            power: Power::Ac,
        };
        let offline = CoarseContext {
            connectivity: Connectivity::Offline,
            ..unknown
        };

        for (context, urgent, confidence, code) in [
            (unknown, false, 0, Some("session_lock_unknown")),
            (ac, false, 0, None),
            (locked, false, 1_000, Some("locked_suppressed")),
            (locked, true, 0, Some("locked_suppressed")),
            (short_idle, false, 0, Some("session_lock_unknown")),
            (long_idle, false, 1_000, Some("long_idle_suppressed")),
            (long_idle, true, 0, Some("session_lock_unknown")),
            (battery, false, 99, Some("battery_threshold")),
            (battery, false, 100, Some("session_lock_unknown")),
            (offline, false, 1_000, Some("offline_deferred")),
            (offline, true, 1_000, Some("offline_deferred")),
        ] {
            let (_, explanation) = context.escalation_check(urgent, confidence);
            assert_eq!(
                explanation.map(|explanation| explanation.reason().code()),
                code
            );
            if let Some((explanation, code)) = explanation.zip(code) {
                assert!(explanation.line().starts_with(&format!("[{code}] ")));
                assert_eq!(
                    WakeExplanation::from_code(code, CoalescedCount::SixOrMore),
                    explanation
                );
            }
        }
    }
}
