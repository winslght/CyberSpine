use super::{Clock, EscalationDraftAge, LIVE_MS, ResidentEscalationDraft};
mod focus;

use self::focus::DailyFocus;
use cyberspine_cognition::wake_gate::{
    Activity, CoarseContext, Connectivity, Power, SessionLock,
    situation::{
        EscalationDraft, SituationAssessment, SituationJudge, SituationReason, SituationTelemetry,
    },
};
use cyberspine_core::TimestampMs;
use cyberspine_sensing::activity::{
    ActivityState, ActivityTransition, DailyFocusSummary, WorkSessionEvent, WorkSessionTracker,
};
use std::fmt;

const MINUTE_MS: TimestampMs = 60_000;
pub(super) const DRAFT_RECOVERY_GRACE_MS: TimestampMs = 10 * MINUTE_MS;
// Allow time for handoff during an outage while bounding retention if recovery is never observed.
pub(super) const DRAFT_MAX_AGE_MS: TimestampMs = 30 * MINUTE_MS;

/// Readings from the trusted host's existing permission-gated collectors, sampled
/// for this poll. Leave a reading unknown when permission or a current value is absent.
#[derive(Clone, Copy, Debug, Default)]
pub struct SituationSignals {
    pub connectivity: Connectivity,
    pub power: Power,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct LiveDraft {
    advice: EscalationDraft,
    tick_ms: TimestampMs,
    wall_ms: TimestampMs,
    recovered_at: Option<(TimestampMs, TimestampMs)>,
}

impl fmt::Debug for LiveDraft {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveDraft")
            .field("advice", &self.advice)
            .field("tick_seconds", &self.tick_ms.div_euclid(1_000))
            .finish()
    }
}

impl LiveDraft {
    pub(super) fn current(self, clock: Clock) -> Option<ResidentEscalationDraft> {
        let age_ms = Self::retained_age_ms(
            clock.unix_ms,
            self.wall_ms,
            self.recovered_at.map(|(_, wall)| wall),
        )?;
        let age = match age_ms {
            age if age < MINUTE_MS => EscalationDraftAge::UnderOneMinute,
            age if age < 10 * MINUTE_MS => EscalationDraftAge::OneToUnderTenMinutes,
            _ => EscalationDraftAge::TenMinutesOrMore,
        };
        Some(ResidentEscalationDraft {
            advice: self.advice,
            tick_seconds: self.tick_ms.div_euclid(1_000),
            age,
        })
    }

    fn retained_age_ms(
        now: TimestampMs,
        generated: TimestampMs,
        recovered: Option<TimestampMs>,
    ) -> Option<TimestampMs> {
        let age = now.saturating_sub(generated);
        ((0..DRAFT_MAX_AGE_MS).contains(&age)
            && recovered.is_none_or(|at| now.saturating_sub(at) < DRAFT_RECOVERY_GRACE_MS))
        .then_some(age)
    }

    fn observe(&mut self, tick: TimestampMs, clock: Clock, reason: SituationReason) -> bool {
        // ContextClear is the judge's confirmed recovery. Recovering and
        // skipped assessments leave the episode open. Record recovery once.
        if reason == SituationReason::ContextClear {
            self.recovered_at.get_or_insert((tick, clock.unix_ms));
        }
        Self::retained_age_ms(tick, self.tick_ms, self.recovered_at.map(|(tick, _)| tick)).is_some()
            && self.current(clock).is_some()
    }
}

#[derive(Default)]
pub(super) struct Perception {
    judge: SituationJudge,
    pub(super) situation: Option<SituationAssessment>,
    pub(super) latest_draft: Option<LiveDraft>,
    work: WorkSessionTracker,
    previous: Option<(TimestampMs, TimestampMs)>,
    last_sample: Option<SituationTelemetry>,
    received_coarse_signals: bool,
    focus: DailyFocus,
}

impl Perception {
    pub(super) fn with_focus_day_boundary_offset(offset_minutes_east: i16) -> Self {
        Self {
            focus: DailyFocus::with_day_boundary_offset(offset_minutes_east),
            ..Self::default()
        }
    }

    pub(super) fn daily_focus(&self, clock: Clock) -> DailyFocusSummary {
        self.focus.summary(clock)
    }

    pub(super) fn disable(&mut self) {
        self.focus.interrupt();
        *self = Self {
            focus: std::mem::take(&mut self.focus),
            ..Self::default()
        };
    }

    pub(super) fn interrupt(&mut self) -> Option<WorkSessionEvent> {
        self.latest_draft = None;
        self.interrupt_observations()
    }

    fn interrupt_observations(&mut self) -> Option<WorkSessionEvent> {
        self.situation = None;
        self.last_sample = None;
        if let Some((tick, _)) = self.previous {
            self.judge
                .step_with_telemetry_and_draft(tick, SituationTelemetry::Unavailable, false);
        }
        self.interrupt_activity()
    }

    fn interrupt_activity(&mut self) -> Option<WorkSessionEvent> {
        self.focus.interrupt();
        let (tick, _) = self.previous.take()?;
        self.work.observe(ActivityTransition {
            at_ms: tick,
            covered_until_ms: tick,
            state: ActivityState::Unknown,
        })
    }

    pub(super) fn observe(
        &mut self,
        tick: TimestampMs,
        clock: Clock,
        context: CoarseContext,
        coarse_supplied: bool,
        cooldown: bool,
    ) -> Option<WorkSessionEvent> {
        let wall = clock.unix_ms;
        let gap = self.previous.is_some_and(|(previous_tick, previous_wall)| {
            !(0..LIVE_MS).contains(&tick.saturating_sub(previous_tick))
                || !(0..LIVE_MS).contains(&wall.saturating_sub(previous_wall))
        });
        self.received_coarse_signals |= coarse_supplied;
        let sample = SituationTelemetry::Sample {
            context,
            valid_until_ms: tick.saturating_add(LIVE_MS),
        };
        let expired = self.last_sample.take_if(|previous| {
            matches!(previous, SituationTelemetry::Sample { valid_until_ms, .. } if tick >= *valid_until_ms)
        });
        let incomplete = if gap && expired.is_some() {
            self.interrupt_activity()
        } else if gap {
            self.interrupt_observations()
        } else {
            None
        };
        self.previous = Some((tick, wall));
        let telemetry = match (context.session_lock, context.activity) {
            (SessionLock::Locked, _) => {
                self.last_sample = None;
                sample
            }
            (SessionLock::Unknown, _) | (_, Activity::Unknown | Activity::IdleBucketUnknown) => {
                self.last_sample = None;
                SituationTelemetry::Unavailable
            }
            _ if !coarse_supplied => expired.unwrap_or(if self.received_coarse_signals {
                SituationTelemetry::Unavailable
            } else {
                SituationTelemetry::Empty
            }),
            _ if context.connectivity == Connectivity::Unknown
                || context.power == Power::Unknown =>
            {
                self.last_sample = None;
                SituationTelemetry::Unavailable
            }
            _ => {
                self.last_sample = Some(sample);
                // Report the expired interval on the poll that detects it. The
                // new reading starts the next interval without bridging the gap.
                if gap {
                    expired.unwrap_or(sample)
                } else {
                    sample
                }
            }
        };
        let (assessment, draft) = self
            .judge
            .step_with_telemetry_and_draft(tick, telemetry, cooldown);
        self.situation = Some(assessment);
        if let Some(advice) = draft {
            self.latest_draft = Some(LiveDraft {
                advice,
                tick_ms: tick,
                wall_ms: wall,
                recovered_at: None,
            });
        } else {
            self.latest_draft
                .take_if(|draft| !draft.observe(tick, clock, assessment.reason));
        }

        let state = match (context.session_lock, context.activity) {
            (SessionLock::Locked, _) => ActivityState::Locked,
            (SessionLock::Unlocked, Activity::Active) => ActivityState::Active,
            (SessionLock::Unlocked, Activity::Idle { .. }) => ActivityState::Idle,
            _ => ActivityState::Unknown,
        };
        self.focus.observe(clock, tick, state);
        // Only a subsequent known poll within the resident's live sampling
        // window can confirm the interval. An unavailable poll ends coverage.
        let event = self.work.observe(ActivityTransition {
            at_ms: tick,
            covered_until_ms: tick.saturating_add(LIVE_MS - 1),
            state,
        });
        incomplete.or(event)
    }
}
