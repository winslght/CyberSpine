use super::LIVE_MS;
use cyberspine_cognition::wake_gate::{
    Activity, CoarseContext, Connectivity, Power, SessionLock,
    situation::{SituationAssessment, SituationJudge},
};
use cyberspine_core::TimestampMs;
use cyberspine_sensing::activity::{
    ActivityState, ActivityTransition, WorkSessionEvent, WorkSessionTracker,
};

/// Readings from the trusted host's existing permission-gated collectors, sampled
/// for this poll. Leave a reading unknown when permission or a current value is absent.
#[derive(Clone, Copy, Debug, Default)]
pub struct SituationSignals {
    pub connectivity: Connectivity,
    pub power: Power,
}

#[derive(Default)]
pub(super) struct Perception {
    judge: SituationJudge,
    pub(super) situation: Option<SituationAssessment>,
    work: WorkSessionTracker,
    previous: Option<(TimestampMs, TimestampMs)>,
}

impl Perception {
    pub(super) fn interrupt(&mut self) -> Option<WorkSessionEvent> {
        self.situation = None;
        let (tick, _) = self.previous.take()?;
        self.judge.step(tick, CoarseContext::default(), false);
        self.work.observe(ActivityTransition {
            at_ms: tick,
            covered_until_ms: tick,
            state: ActivityState::Unknown,
        })
    }

    pub(super) fn observe(
        &mut self,
        tick: TimestampMs,
        wall: TimestampMs,
        context: CoarseContext,
        cooldown: bool,
    ) -> Option<WorkSessionEvent> {
        let gap = self.previous.is_some_and(|(previous_tick, previous_wall)| {
            !(0..LIVE_MS).contains(&tick.saturating_sub(previous_tick))
                || !(0..LIVE_MS).contains(&wall.saturating_sub(previous_wall))
        });
        let incomplete = if gap { self.interrupt() } else { None };
        self.previous = Some((tick, wall));
        self.situation = Some(self.judge.step(tick, context, cooldown));

        let state = match (context.session_lock, context.activity) {
            (SessionLock::Locked, _) => ActivityState::Locked,
            (SessionLock::Unlocked, Activity::Active) => ActivityState::Active,
            (SessionLock::Unlocked, Activity::Idle { .. }) => ActivityState::Idle,
            _ => ActivityState::Unknown,
        };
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
