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
