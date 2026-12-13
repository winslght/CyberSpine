//! A local judgment across coarse samples, with one escalation signal per episode.

use super::context::BATTERY_MIN_CONFIDENCE_MILLI;
use super::{Activity, CoarseContext, Connectivity, Power, SessionLock, WakeReason};
use cyberspine_core::TimestampMs;

const ADVERSE_SAMPLES: u8 = 3;
const RECOVERY_SAMPLES: u8 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SituationDecision {
    Quiet,
    Watch,
    /// The offline situation warrants local attention. Emitted once per episode.
    Escalate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SituationReason {
    ContextClear,
    Locked,
    UnknownContext,
    LongIdle,
    ClockNotAdvanced,
    OfflineObserved,
    OfflineSustained,
    DismissalCooldown,
    AlreadyEscalated,
    Recovering,
}

impl SituationReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::ContextClear => "context_clear",
            Self::Locked => "locked",
            Self::UnknownContext => "unknown_context",
            Self::LongIdle => "long_idle",
            Self::ClockNotAdvanced => "clock_not_advanced",
            Self::OfflineObserved => "offline_observed",
            Self::OfflineSustained => "offline_sustained",
            Self::DismissalCooldown => "dismissal_cooldown",
            Self::AlreadyEscalated => "already_escalated",
            Self::Recovering => "recovering",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SituationAssessment {
    pub decision: SituationDecision,
    pub reason: SituationReason,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Episode {
    #[default]
    Quiet,
    Watching,
    Escalated,
}

#[derive(Debug, Default)]
pub struct SituationJudge {
    latest_ms: Option<TimestampMs>,
    episode: Episode,
    adverse_samples: u8,
    recovery_samples: u8,
}

impl SituationJudge {
    /// Advance once per fresh coarse sample. Repeated or older timestamps break
    /// confirmation streaks. Missing, stale, or unavailable readings must be unknown.
    /// Pass the inverse of `CognitionLoop::allows_proposal` for the applicable
    /// proposal kind as `dismissal_cooldown_active`.
    pub fn step(
        &mut self,
        now: TimestampMs,
        context: CoarseContext,
        dismissal_cooldown_active: bool,
    ) -> SituationAssessment {
        use SituationDecision::{Escalate, Quiet, Watch};
        use SituationReason::*;

        // Use the wake gate's non-urgent rules at its admitted battery threshold.
        // Offline is a local concern and the gate still defers cloud work for it.
        let blocker = context.blocking_rule(false, BATTERY_MIN_CONFIDENCE_MILLI);
        let fresh = self.latest_ms.is_none_or(|latest| now > latest);
        if fresh {
            self.latest_ms = Some(now);
        }
        let unavailable = match blocker {
            Some((_, WakeReason::LockedSuppressed)) => Some(Locked),
            _ if matches!(
                context.activity,
                Activity::Unknown | Activity::IdleBucketUnknown
            ) || context.session_lock == SessionLock::Unknown
                || context.connectivity == Connectivity::Unknown
                || context.power == Power::Unknown =>
            {
                Some(UnknownContext)
            }
            Some((_, WakeReason::LongIdleSuppressed)) => Some(LongIdle),
            _ if !fresh => Some(ClockNotAdvanced),
            _ => None,
        };

        let (decision, reason) = if let Some(reason) = unavailable {
            self.adverse_samples = 0;
            self.recovery_samples = 0;
            if self.episode == Episode::Watching {
                self.episode = Episode::Quiet;
            }
            (Quiet, reason)
        } else if matches!(blocker, Some((_, WakeReason::OfflineDeferred))) {
            self.recovery_samples = 0;
            self.adverse_samples = (self.adverse_samples + 1).min(ADVERSE_SAMPLES);
            match self.episode {
                Episode::Escalated => (Watch, AlreadyEscalated),
                _ => {
                    self.episode = Episode::Watching;
                    if self.adverse_samples < ADVERSE_SAMPLES {
                        (Watch, OfflineObserved)
                    } else if dismissal_cooldown_active {
                        (Watch, DismissalCooldown)
                    } else {
                        self.episode = Episode::Escalated;
                        (Escalate, OfflineSustained)
                    }
                }
            }
        } else {
            self.adverse_samples = 0;
            if self.episode != Episode::Quiet {
                self.recovery_samples += 1;
                if self.recovery_samples == RECOVERY_SAMPLES {
                    self.episode = Episode::Quiet;
                    self.recovery_samples = 0;
                }
            }
            if self.episode == Episode::Quiet {
                (Quiet, ContextClear)
            } else {
                (Watch, Recovering)
            }
        };
        SituationAssessment { decision, reason }
    }
}
