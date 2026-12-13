use super::{Clock, LIVE_MS, ResidentEscalationDraft};
mod focus;

use self::focus::DailyFocus;
use cyberspine_cognition::wake_gate::{
    Activity, CoarseContext, Connectivity, Power, SessionLock,
    situation::{SituationAssessment, SituationJudge, SituationReason, SituationTelemetry},
};
use cyberspine_core::TimestampMs;
use cyberspine_sensing::activity::{
    ActivityState, ActivityTransition, DailyFocusSummary, WorkSessionEvent, WorkSessionTracker,
};
use std::fmt;

/// Readings from the trusted host's existing permission-gated collectors, sampled
/// for this poll. Leave a reading unknown when permission or a current value is absent.
#[derive(Clone, Copy, Debug, Default)]
pub struct SituationSignals {
    pub connectivity: Connectivity,
    pub power: Power,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct LiveDraft {
    draft: ResidentEscalationDraft,
    tick_ms: TimestampMs,
    wall_ms: TimestampMs,
}

impl fmt::Debug for LiveDraft {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.draft.fmt(formatter)
    }
}

impl LiveDraft {
    pub(super) fn current(self, clock: Clock) -> Option<ResidentEscalationDraft> {
        (0..LIVE_MS)
            .contains(&clock.unix_ms.saturating_sub(self.wall_ms))
            .then_some(self.draft)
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
        self.situation = None;
        self.latest_draft = None;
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
            self.interrupt()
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
                draft: ResidentEscalationDraft {
                    advice,
                    tick_seconds: tick.div_euclid(1_000),
                },
                tick_ms: tick,
                wall_ms: wall,
            });
        } else {
            // A later offline poll can confirm the episode without extending
            // the original draft's life. Recovery or invalid telemetry clears it.
            self.latest_draft = self.latest_draft.filter(|draft| {
                assessment.reason == SituationReason::AlreadyEscalated
                    && (0..LIVE_MS).contains(&tick.saturating_sub(draft.tick_ms))
                    && draft.current(clock).is_some()
            });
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
