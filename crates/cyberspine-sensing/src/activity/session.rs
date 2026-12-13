use super::{ActivityState, ActivityTransition, DurationBucket};
use cyberspine_core::TimestampMs;
use serde::Serialize;

const SESSION_END_BREAK_MS: u64 = 5 * 60 * 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WorkSessionEvent {
    Started,
    Ended {
        /// None means the session ended with incomplete coverage.
        duration_bucket: Option<DurationBucket>,
        /// Observed idle or lock breaks followed by confirmed activity.
        interruption_count: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InterruptionBucket {
    None,
    /// One to three observed interruptions.
    Few,
    /// Four or more observed interruptions.
    Many,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DailyFocusSummary {
    NoData,
    Summarized {
        /// Bucket of the guaranteed minimum active time. None means zero
        /// duration could be credited from the supplied session ends.
        total_focus: Option<DurationBucket>,
        /// Bucket of the guaranteed minimum longest uninterrupted active
        /// stretch, with the same zero-credit convention as `total_focus`.
        longest_stretch: Option<DurationBucket>,
        interruptions: InterruptionBucket,
        has_unknown_gaps: bool,
    },
}

/// Aggregate work-session events selected by the caller for one day.
/// Starts carry no duration. An incomplete session end flags a gap and
/// contributes only its confirmed interruptions. Gaps outside supplied events
/// are invisible to this fold. With no session ends the result is `NoData`.
pub fn summarize_daily_focus(
    events: impl IntoIterator<Item = WorkSessionEvent>,
) -> DailyFocusSummary {
    let mut total_focus_ms: u64 = 0;
    let mut longest_stretch_ms = 0;
    let mut interruptions: u64 = 0;
    let mut has_unknown_gaps = false;

    for event in events {
        let WorkSessionEvent::Ended {
            duration_bucket,
            interruption_count,
        } = event
        else {
            continue;
        };
        interruptions = interruptions.saturating_add(interruption_count);
        let Some(duration) = duration_bucket else {
            has_unknown_gaps = true;
            continue;
        };

        // The elapsed bucket includes resumed breaks. Deduct their maximum
        // possible time while preserving the confirmed start of the session.
        let break_ms = interruption_count.saturating_mul(SESSION_END_BREAK_MS - 1);
        let focus_ms = duration
            .episode_minimum_ms()
            .saturating_sub(break_ms)
            .max(1);
        total_focus_ms = total_focus_ms.saturating_add(focus_ms);

        // At least one stretch is as long as the average across the runs.
        let stretches = interruption_count.saturating_add(1);
        longest_stretch_ms = longest_stretch_ms.max(focus_ms.div_ceil(stretches));
    }

    if total_focus_ms == 0 && !has_unknown_gaps {
        return DailyFocusSummary::NoData;
    }
    DailyFocusSummary::Summarized {
        total_focus: (total_focus_ms > 0).then(|| DurationBucket::from_millis(total_focus_ms)),
        longest_stretch: (longest_stretch_ms > 0)
            .then(|| DurationBucket::from_millis(longest_stretch_ms)),
        interruptions: match interruptions {
            0 => InterruptionBucket::None,
            1..=3 => InterruptionBucket::Few,
            _ => InterruptionBucket::Many,
        },
        has_unknown_gaps,
    }
}

/// Tracks one work session with constant memory and no clock of its own.
///
/// Supply coarse activity observations with source-supported coverage.
/// A lone observation is silent. A subsequent observation can confirm the
/// preceding positive-length interval only if it has continuous coverage.
/// Silence in a change-only stream cannot extend coverage.
///
/// A confirmed active interval starts a session. A continuous idle or locked
/// break shorter than five minutes counts once when activity is confirmed again.
/// At five minutes the session ends at the start of the break. The elapsed
/// duration includes resumed breaks. A gap, unknown state or clock regression
/// ends an open session without a duration. Report an unknown observation when
/// collection stops if the open session needs to be reported as incomplete.
#[derive(Default)]
pub struct WorkSessionTracker {
    previous: Option<ActivityTransition>,
    session: Option<OpenSession>,
}

struct OpenSession {
    started_at_ms: TimestampMs,
    break_started_at_ms: Option<TimestampMs>,
    interruption_count: u64,
}

impl WorkSessionTracker {
    /// Equal-time known observations replace the baseline without adding time.
    pub fn observe(&mut self, sample: ActivityTransition) -> Option<WorkSessionEvent> {
        if sample.state == ActivityState::Unknown || sample.covered_until_ms < sample.at_ms {
            self.previous = None;
            return self.end(None);
        }
        let previous = self.previous.replace(sample)?;
        if sample.at_ms < previous.at_ms || sample.at_ms > previous.covered_until_ms {
            return self.end(None);
        }
        if sample.at_ms == previous.at_ms {
            return None;
        }

        match (&mut self.session, previous.state) {
            (None, ActivityState::Active) => {
                self.session = Some(OpenSession {
                    started_at_ms: previous.at_ms,
                    break_started_at_ms: None,
                    interruption_count: 0,
                });
                Some(WorkSessionEvent::Started)
            }
            (Some(session), ActivityState::Active) => {
                if session.break_started_at_ms.take().is_some() {
                    session.interruption_count = session.interruption_count.saturating_add(1);
                }
                None
            }
            (Some(session), ActivityState::Idle | ActivityState::Locked) => {
                let break_start = *session.break_started_at_ms.get_or_insert(previous.at_ms);
                if sample.at_ms.abs_diff(break_start) < SESSION_END_BREAK_MS {
                    return None;
                }
                let duration = break_start.abs_diff(session.started_at_ms);
                self.end(Some(DurationBucket::from_millis(duration)))
            }
            _ => None,
        }
    }

    fn end(&mut self, duration_bucket: Option<DurationBucket>) -> Option<WorkSessionEvent> {
        self.session.take().map(|session| WorkSessionEvent::Ended {
            duration_bucket,
            interruption_count: session.interruption_count,
        })
    }
}
