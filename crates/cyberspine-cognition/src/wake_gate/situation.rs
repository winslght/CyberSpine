//! A local judgment across coarse samples, with one escalation signal per episode.

use super::context::BATTERY_MIN_CONFIDENCE_MILLI;
use super::{Activity, CoarseContext, Connectivity, Power, SessionLock, WakeReason};
use cyberspine_core::TimestampMs;

const ADVERSE_SAMPLES: u8 = 3;
const RECOVERY_SAMPLES: u8 = 2;
const DRAFT_COOLDOWN_MS: TimestampMs = 60_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SituationDecision {
    Quiet,
    Watch,
    /// The offline situation warrants local attention. Emitted once per episode.
    Escalate,
    /// The telemetry could not support a judgment.
    Unjudged,
}

/// Telemetry supplied by the caller for one judgment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SituationTelemetry {
    /// The input contains no readings and reports no collection failure.
    Empty,
    /// A required reading could not be obtained.
    Unavailable,
    Sample {
        context: CoarseContext,
        /// Earliest validity deadline of the required readings, on the `now` clock.
        valid_until_ms: TimestampMs,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SituationReason {
    ContextClear,
    Locked,
    UnknownContext,
    EmptyTelemetry,
    UnavailableTelemetry,
    StaleTelemetry,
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
            Self::EmptyTelemetry => "empty_telemetry",
            Self::UnavailableTelemetry => "unavailable_telemetry",
            Self::StaleTelemetry => "stale_telemetry",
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SustainedDuration {
    UnderOneMinute,
    OneMinuteOrMore,
}

/// Local advice about whether a situation warrants attention.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EscalationDraft {
    pub situation: SituationDecision,
    pub reason: SituationReason,
    pub duration: SustainedDuration,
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
    adverse_since_ms: Option<TimestampMs>,
    recovery_samples: u8,
    last_draft_ms: Option<TimestampMs>,
}

impl SituationJudge {
    /// Advance once per coarse sample whose freshness the caller already checked.
    /// Missing or untrustworthy readings must be unknown. Use `step_with_telemetry`
    /// when the caller can supply an expiry or identify why readings are absent.
    /// Pass the inverse of `CognitionLoop::allows_proposal` for the applicable
    /// proposal kind as `dismissal_cooldown_active`.
    pub fn step(
        &mut self,
        now: TimestampMs,
        context: CoarseContext,
        dismissal_cooldown_active: bool,
    ) -> SituationAssessment {
        self.judge(now, Ok(context), dismissal_cooldown_active)
    }

    /// Advance once per new sample within its existing validity window. Use a
    /// monotonic clock for both `now` and the deadline. The deadline is exclusive.
    pub fn step_with_telemetry(
        &mut self,
        now: TimestampMs,
        telemetry: SituationTelemetry,
        dismissal_cooldown_active: bool,
    ) -> SituationAssessment {
        let context = match telemetry {
            SituationTelemetry::Empty => Err(SituationReason::EmptyTelemetry),
            SituationTelemetry::Unavailable => Err(SituationReason::UnavailableTelemetry),
            SituationTelemetry::Sample { valid_until_ms, .. } if now >= valid_until_ms => {
                Err(SituationReason::StaleTelemetry)
            }
            SituationTelemetry::Sample { context, .. } => Ok(context),
        };
        self.judge(now, context, dismissal_cooldown_active)
    }

    /// Advance the existing judgment and return advisory data on its escalation edge.
    /// A draft cooldown spans episodes. An edge during cooldown emits nothing,
    /// and sustained recovery is required before another edge can occur.
    /// As with `step_with_telemetry`, report collection gaps as missing or stale.
    pub fn step_with_telemetry_and_draft(
        &mut self,
        now: TimestampMs,
        telemetry: SituationTelemetry,
        dismissal_cooldown_active: bool,
    ) -> (SituationAssessment, Option<EscalationDraft>) {
        let assessment = self.step_with_telemetry(now, telemetry, dismissal_cooldown_active);
        if assessment.decision != SituationDecision::Escalate
            || self
                .last_draft_ms
                .is_some_and(|last| now.saturating_sub(last) < DRAFT_COOLDOWN_MS)
        {
            return (assessment, None);
        }
        let draft = self.adverse_since_ms.map(|since| {
            self.last_draft_ms = Some(now);
            EscalationDraft {
                situation: assessment.decision,
                reason: assessment.reason,
                duration: if now.saturating_sub(since) < 60_000 {
                    SustainedDuration::UnderOneMinute
                } else {
                    SustainedDuration::OneMinuteOrMore
                },
            }
        });
        (assessment, draft)
    }

    fn judge(
        &mut self,
        now: TimestampMs,
        context: Result<CoarseContext, SituationReason>,
        dismissal_cooldown_active: bool,
    ) -> SituationAssessment {
        use SituationDecision::{Escalate, Quiet, Unjudged, Watch};
        use SituationReason::*;

        let fresh = self.latest_ms.is_none_or(|latest| now > latest);
        if fresh {
            self.latest_ms = Some(now);
        }
        let context = match context {
            Ok(context) => context,
            Err(reason) => return self.skip(Unjudged, reason),
        };

        // Use the wake gate's non-urgent rules at its admitted battery threshold.
        // Offline is a local concern and the gate still defers cloud work for it.
        let blocker = context.blocking_rule(false, BATTERY_MIN_CONFIDENCE_MILLI);
        match blocker {
            Some((_, WakeReason::LockedSuppressed)) => return self.skip(Quiet, Locked),
            _ if matches!(
                context.activity,
                Activity::Unknown | Activity::IdleBucketUnknown
            ) || context.session_lock == SessionLock::Unknown
                || context.connectivity == Connectivity::Unknown
                || context.power == Power::Unknown =>
            {
                return self.skip(Unjudged, UnknownContext);
            }
            Some((_, WakeReason::LongIdleSuppressed)) => return self.skip(Quiet, LongIdle),
            _ if !fresh => return self.skip(Quiet, ClockNotAdvanced),
            _ => {}
        }

        let (decision, reason) = if matches!(blocker, Some((_, WakeReason::OfflineDeferred))) {
            self.recovery_samples = 0;
            self.adverse_since_ms.get_or_insert(now);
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
            self.adverse_since_ms = None;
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

    fn skip(
        &mut self,
        decision: SituationDecision,
        reason: SituationReason,
    ) -> SituationAssessment {
        self.adverse_samples = 0;
        self.adverse_since_ms = None;
        self.recovery_samples = 0;
        if self.episode == Episode::Watching {
            self.episode = Episode::Quiet;
        }
        SituationAssessment { decision, reason }
    }
}
