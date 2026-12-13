/// A stable reason for the gate's own decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum WakeReason {
    IdleStateUnavailable,
    UrgentRequest,
    ScheduledRequest,
    NoWakeRequested,
    AwayDeferred,
    IdleRateLimited,
    IdleForegroundDeferred,
    ForegroundChanged,
    ActiveWithDeferredRequests,
    IdleIntervalReady,
    OfflineDeferred,
    LockedSuppressed,
    SessionLockUnknown,
    LongIdleSuppressed,
    IdleBucketUnknown,
    BatteryThreshold,
    CoarseContextClear,
    Unknown,
}

impl WakeReason {
    /// Stable machine-readable code. Persist this value instead of the display line.
    pub fn code(self) -> &'static str {
        self.description().0
    }

    fn from_code(code: &str) -> Self {
        use WakeReason::*;

        [
            IdleStateUnavailable,
            UrgentRequest,
            ScheduledRequest,
            NoWakeRequested,
            AwayDeferred,
            IdleRateLimited,
            IdleForegroundDeferred,
            ForegroundChanged,
            ActiveWithDeferredRequests,
            IdleIntervalReady,
            OfflineDeferred,
            LockedSuppressed,
            SessionLockUnknown,
            LongIdleSuppressed,
            IdleBucketUnknown,
            BatteryThreshold,
            CoarseContextClear,
        ]
        .into_iter()
        .find(|reason| reason.code() == code)
        .unwrap_or(Unknown)
    }

    fn description(self) -> (&'static str, &'static str) {
        use WakeReason::*;

        match self {
            IdleStateUnavailable => (
                "idle_state_unavailable",
                "Used the regular schedule because desktop activity was unavailable",
            ),
            UrgentRequest => (
                "urgent_request",
                "Passed the urgent request to regular checks",
            ),
            ScheduledRequest => (
                "scheduled_request",
                "Used the regular schedule for a non-urgent request",
            ),
            NoWakeRequested => ("no_wake_requested", "Stayed quiet because no wake was due"),
            AwayDeferred => (
                "away_deferred",
                "Deferred a wake while the desktop was away",
            ),
            IdleRateLimited => (
                "idle_rate_limited",
                "Deferred a wake because the last idle check was too recent",
            ),
            IdleForegroundDeferred => (
                "idle_foreground_deferred",
                "Deferred a foreground wake while the desktop was idle",
            ),
            ForegroundChanged => ("foreground_changed", "Woke after a foreground change"),
            ActiveWithDeferredRequests => (
                "active_with_deferred_requests",
                "Woke to review deferred requests while the desktop was active",
            ),
            IdleIntervalReady => ("idle_interval_ready", "Woke for a scheduled idle check"),
            OfflineDeferred => (
                "offline_deferred",
                "Deferred cloud escalation while offline",
            ),
            LockedSuppressed => (
                "locked_suppressed",
                "Suppressed escalation while the session was locked",
            ),
            SessionLockUnknown => (
                "session_lock_unknown",
                "Coarse context permits escalation with the session lock state unknown",
            ),
            LongIdleSuppressed => (
                "long_idle_suppressed",
                "Suppressed a non-urgent escalation after prolonged idle",
            ),
            IdleBucketUnknown => (
                "idle_bucket_unknown",
                "Existing checks withheld escalation with the idle bucket unknown",
            ),
            BatteryThreshold => (
                "battery_threshold",
                "Suppressed escalation below the battery confidence threshold",
            ),
            CoarseContextClear => (
                "coarse_context_clear",
                "Coarse context permits escalation to proceed",
            ),
            Unknown => ("unknown", "Wake decision reason unavailable"),
        }
    }
}

/// Coarse count of deferred requests queued or released by this decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoalescedCount {
    None,
    One,
    TwoToFive,
    SixOrMore,
}

/// A projection containing only a fixed reason and a bucketed count.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WakeExplanation {
    reason: WakeReason,
    coalesced: CoalescedCount,
}

impl WakeExplanation {
    pub(crate) fn new(reason: WakeReason, coalesced: u16) -> Self {
        let coalesced = match coalesced {
            0 => CoalescedCount::None,
            1 => CoalescedCount::One,
            2..=5 => CoalescedCount::TwoToFive,
            _ => CoalescedCount::SixOrMore,
        };
        Self { reason, coalesced }
    }

    /// Recover the projection from a code and count bucket. Unknown codes collapse to one fallback.
    pub fn from_code(code: &str, coalesced: CoalescedCount) -> Self {
        let reason = WakeReason::from_code(code);
        let coalesced = match reason {
            WakeReason::AwayDeferred
            | WakeReason::IdleRateLimited
            | WakeReason::IdleForegroundDeferred
            | WakeReason::ActiveWithDeferredRequests
            | WakeReason::IdleIntervalReady => coalesced,
            _ => CoalescedCount::None,
        };
        Self { reason, coalesced }
    }

    pub fn reason(self) -> WakeReason {
        self.reason
    }

    pub fn coalesced_count(self) -> CoalescedCount {
        self.coalesced
    }

    /// Render the decision and reason first, followed by the count when present.
    pub fn line(self) -> String {
        let (code, description) = self.reason.description();
        if matches!(
            self.reason,
            WakeReason::OfflineDeferred
                | WakeReason::LockedSuppressed
                | WakeReason::SessionLockUnknown
                | WakeReason::LongIdleSuppressed
                | WakeReason::IdleBucketUnknown
                | WakeReason::BatteryThreshold
        ) {
            return format!("[{code}] {description}.");
        }
        let count = match self.coalesced {
            CoalescedCount::None => return format!("{description}."),
            CoalescedCount::One => "1 deferred request",
            CoalescedCount::TwoToFive => "2–5 deferred requests",
            CoalescedCount::SixOrMore => "6+ deferred requests",
        };
        format!("{description} ({count}).")
    }
}
