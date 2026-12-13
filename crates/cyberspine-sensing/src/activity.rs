//! Bounded summaries of caller-supplied activity transitions and work sessions.

mod session;

pub use session::{
    DailyFocusSummary, InterruptionBucket, WorkSessionEvent, WorkSessionTracker,
    summarize_daily_focus,
};

use cyberspine_core::TimestampMs;
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    Active,
    Idle,
    Locked,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityTransition {
    pub at_ms: TimestampMs,
    /// Exclusive end of confirmed coverage on the same clock as `at_ms`.
    pub covered_until_ms: TimestampMs,
    pub state: ActivityState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DurationBucket {
    UnderMinute,
    OneToFiveMinutes,
    FiveToThirtyMinutes,
    ThirtyMinutesOrMore,
}

impl DurationBucket {
    const ONE_MINUTE_MS: u64 = 60_000;
    const FIVE_MINUTES_MS: u64 = 300_000;
    const THIRTY_MINUTES_MS: u64 = 1_800_000;

    fn from_millis(duration_ms: u64) -> Self {
        match duration_ms {
            ..Self::ONE_MINUTE_MS => Self::UnderMinute,
            Self::ONE_MINUTE_MS..Self::FIVE_MINUTES_MS => Self::OneToFiveMinutes,
            Self::FIVE_MINUTES_MS..Self::THIRTY_MINUTES_MS => Self::FiveToThirtyMinutes,
            _ => Self::ThirtyMinutesOrMore,
        }
    }

    /// Minimum duration of a positive-length episode in this bucket.
    fn episode_minimum_ms(self) -> u64 {
        match self {
            Self::UnderMinute => 1,
            Self::OneToFiveMinutes => Self::ONE_MINUTE_MS,
            Self::FiveToThirtyMinutes => Self::FIVE_MINUTES_MS,
            Self::ThirtyMinutesOrMore => Self::THIRTY_MINUTES_MS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ActivityEpisode {
    pub state: ActivityState,
    pub duration_bucket: DurationBucket,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct ActivitySummary {
    /// Most recent episodes, in chronological order.
    pub episodes: VecDeque<ActivityEpisode>,
    /// Boundaries between positive-duration episodes, including unknown spans
    /// and boundaries whose episodes were dropped.
    pub transition_count: u64,
    pub dropped_episodes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivitySummaryError {
    ReversedWindow,
    TransitionOutsideWindow,
    TransitionOutOfOrder,
    ReversedCoverage,
}

/// Fold ordered transitions over the half-open window `[start_ms, end_ms)`.
/// Transitions may occur at either endpoint. The last transition at a given
/// time takes effect there. Each transition supersedes prior coverage, and
/// time outside confirmed coverage is unknown. Adjacent equal states merge.
/// A zero cap keeps counts only. Memory is bounded by the cap plus one run.
pub fn summarize_activity(
    transitions: impl IntoIterator<Item = ActivityTransition>,
    start_ms: TimestampMs,
    end_ms: TimestampMs,
    max_episodes: usize,
) -> Result<ActivitySummary, ActivitySummaryError> {
    if end_ms < start_ms {
        return Err(ActivitySummaryError::ReversedWindow);
    }

    let mut fold = EpisodeFold {
        summary: ActivitySummary::default(),
        run: None,
        max_episodes,
    };
    let mut cursor = start_ms;
    let mut covered_until = start_ms;
    let mut state = ActivityState::Unknown;
    for transition in transitions {
        if !(start_ms..=end_ms).contains(&transition.at_ms) {
            return Err(ActivitySummaryError::TransitionOutsideWindow);
        }
        if transition.at_ms < cursor {
            return Err(ActivitySummaryError::TransitionOutOfOrder);
        }
        if transition.covered_until_ms < transition.at_ms {
            return Err(ActivitySummaryError::ReversedCoverage);
        }

        fold.cover(cursor, transition.at_ms, covered_until, state);
        cursor = transition.at_ms;
        covered_until = transition.covered_until_ms;
        state = transition.state;
    }
    fold.cover(cursor, end_ms, covered_until, state);
    fold.close_run();
    Ok(fold.summary)
}

struct EpisodeFold {
    summary: ActivitySummary,
    run: Option<(ActivityState, u64)>,
    max_episodes: usize,
}

impl EpisodeFold {
    fn cover(
        &mut self,
        start: TimestampMs,
        end: TimestampMs,
        covered_until: TimestampMs,
        state: ActivityState,
    ) {
        let covered_end = covered_until.clamp(start, end);
        self.extend(state, covered_end.abs_diff(start));
        self.extend(ActivityState::Unknown, end.abs_diff(covered_end));
    }

    fn extend(&mut self, state: ActivityState, duration_ms: u64) {
        if duration_ms == 0 {
            return;
        }
        if let Some((run_state, run_ms)) = &mut self.run {
            if *run_state == state {
                *run_ms += duration_ms;
                return;
            }
            self.close_run();
            self.summary.transition_count += 1;
        }
        self.run = Some((state, duration_ms));
    }

    fn close_run(&mut self) {
        let Some((state, duration_ms)) = self.run.take() else {
            return;
        };
        if self.summary.episodes.len() == self.max_episodes {
            self.summary.episodes.pop_front();
            self.summary.dropped_episodes += 1;
        }
        if self.max_episodes > 0 {
            self.summary.episodes.push_back(ActivityEpisode {
                state,
                duration_bucket: DurationBucket::from_millis(duration_ms),
            });
        }
    }
}

#[cfg(test)]
mod tests;
