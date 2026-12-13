use super::{WakeExplanation, WakeReason};
use std::time::Duration;

const LONG_IDLE: Duration = Duration::from_secs(5 * 60);
// The regular loop has no minimum confidence. One notch is 100 thousandths.
const BATTERY_MIN_CONFIDENCE_MILLI: u16 = 100;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Activity {
    Active,
    Idle {
        long: bool,
    },
    Locked,
    #[default]
    Unknown,
}

impl Activity {
    /// Bucket a known idle duration without retaining the duration.
    pub fn idle_for(duration: Duration) -> Self {
        Self::Idle {
            long: duration >= LONG_IDLE,
        }
    }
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
    pub connectivity: Connectivity,
    pub power: Power,
}

impl CoarseContext {
    /// Check an otherwise eligible escalation. Urgency comes from trusted caller policy.
    pub(crate) fn escalation_hold(
        self,
        urgent: bool,
        confidence_milli: u16,
    ) -> Option<WakeExplanation> {
        let reason = match self {
            Self {
                connectivity: Connectivity::Offline,
                ..
            } => WakeReason::OfflineDeferred,
            Self {
                activity: Activity::Locked,
                ..
            } if !urgent => WakeReason::LockedSuppressed,
            Self {
                activity: Activity::Idle { long: true },
                ..
            } if !urgent => WakeReason::LongIdleSuppressed,
            Self {
                power: Power::Battery,
                ..
            } if confidence_milli < BATTERY_MIN_CONFIDENCE_MILLI => WakeReason::BatteryThreshold,
            _ => return None,
        };
        Some(WakeExplanation::new(reason, 0))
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
            activity: Activity::Locked,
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
            connectivity: Connectivity::Online,
            power: Power::Ac,
        };
        let offline = CoarseContext {
            connectivity: Connectivity::Offline,
            ..locked
        };

        for (context, urgent, confidence, code) in [
            (unknown, false, 0, None),
            (ac, false, 0, None),
            (locked, false, 1_000, Some("locked_suppressed")),
            (locked, true, 0, None),
            (short_idle, false, 0, None),
            (long_idle, false, 1_000, Some("long_idle_suppressed")),
            (long_idle, true, 0, None),
            (battery, false, 99, Some("battery_threshold")),
            (battery, false, 100, None),
            (offline, false, 1_000, Some("offline_deferred")),
            (offline, true, 1_000, Some("offline_deferred")),
        ] {
            let hold = context.escalation_hold(urgent, confidence);
            assert_eq!(hold.map(|explanation| explanation.reason().code()), code);
            if let Some((hold, code)) = hold.zip(code) {
                assert!(hold.line().starts_with(&format!("[{code}] ")));
                assert_eq!(
                    WakeExplanation::from_code(code, CoalescedCount::SixOrMore),
                    hold
                );
            }
        }
    }
}
