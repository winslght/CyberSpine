use crate::{Connector, ReadClient, Role, View};
pub use cyberspine_agent::resident::desktop::{
    DailyFocusSummary, DurationBucket, InterruptionBucket,
};
use cyberspine_ui::daily_focus::{DailyFocusInput, FocusDurationBucket, FocusInterruptionBucket};
use serde::Deserialize;

pub(super) const DAILY_FOCUS_METHOD: &str = "daily_focus";
pub(super) const MAX_DAILY_FOCUS_RESPONSE: usize = 512;

/// Supplies the resident's current coarse summary for today. Return `None`
/// if the resident cannot provide a summary, and `Some(NoData)` if the
/// resident checked today's records and has no summary to report.
pub trait DailyFocusProvider: Send + Sync {
    fn daily_focus(&self) -> Option<DailyFocusSummary>;
}

impl<C: Connector> ReadClient<C> {
    /// Ui-role read. `None` means no valid summary reply was received.
    pub fn daily_focus(&self) -> Option<DailyFocusSummary> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(DAILY_FOCUS_METHOD, MAX_DAILY_FOCUS_RESPONSE)? {
            View::DailyFocus(summary) => Some(summary),
            _ => None,
        }
    }
}

/// Project the resident's buckets into the window's presentation inputs.
pub fn daily_focus_input(summary: DailyFocusSummary) -> DailyFocusInput {
    match summary {
        DailyFocusSummary::NoData => DailyFocusInput::NoData,
        DailyFocusSummary::Summarized {
            total_focus,
            longest_stretch,
            interruptions,
            has_unknown_gaps,
        } => DailyFocusInput::Summarized {
            total_focus: total_focus.map(duration_input),
            longest_stretch: longest_stretch.map(duration_input),
            interruptions: match interruptions {
                InterruptionBucket::None => FocusInterruptionBucket::None,
                InterruptionBucket::Few => FocusInterruptionBucket::Few,
                InterruptionBucket::Many => FocusInterruptionBucket::Many,
            },
            has_unknown_gaps,
        },
    }
}

fn duration_input(bucket: DurationBucket) -> FocusDurationBucket {
    match bucket {
        DurationBucket::UnderMinute => FocusDurationBucket::UnderMinute,
        DurationBucket::OneToFiveMinutes => FocusDurationBucket::OneToFiveMinutes,
        DurationBucket::FiveToThirtyMinutes => FocusDurationBucket::FiveToThirtyMinutes,
        DurationBucket::ThirtyMinutesOrMore => FocusDurationBucket::ThirtyMinutesOrMore,
    }
}

// The resident's summary already serializes. Describe the same shape for
// strict decoding without changing the sensing crate.
#[derive(Deserialize)]
#[serde(
    remote = "DailyFocusSummary",
    tag = "status",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(super) enum Summary {
    // An empty struct variant also rejects unexpected fields on a NoData reply.
    NoData {},
    Summarized {
        #[serde(deserialize_with = "deserialize_duration")]
        total_focus: Option<DurationBucket>,
        #[serde(deserialize_with = "deserialize_duration")]
        longest_stretch: Option<DurationBucket>,
        #[serde(with = "Interruptions")]
        interruptions: InterruptionBucket,
        has_unknown_gaps: bool,
    },
}

#[derive(Deserialize)]
#[serde(remote = "InterruptionBucket", rename_all = "snake_case")]
enum Interruptions {
    None,
    Few,
    Many,
}

#[derive(Deserialize)]
#[serde(remote = "DurationBucket", rename_all = "snake_case")]
enum Duration {
    UnderMinute,
    OneToFiveMinutes,
    FiveToThirtyMinutes,
    ThirtyMinutesOrMore,
}

fn deserialize_duration<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<DurationBucket>, D::Error> {
    #[derive(Deserialize)]
    struct Wire(#[serde(with = "Duration")] DurationBucket);

    Option::<Wire>::deserialize(deserializer).map(|bucket| bucket.map(|wire| wire.0))
}

#[cfg(all(test, unix))]
mod tests;
