//! Presentation of caller-supplied counts for the last seven days.

pub use crate::focus_counts::{FocusCountBucket, FocusCountsKind, FocusCountsLine};

/// The number of days with records in a recorded seven-day summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordedDays(u8);

impl RecordedDays {
    /// Zero days belong to `WeeklyFocusCountsInput::NoData`.
    pub fn new(days: u8) -> Option<Self> {
        (1..=7).contains(&days).then_some(Self(days))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeeklyFocusCountsInput {
    /// The source reported no records across the entire seven-day window.
    NoData,
    /// The seven-day counts could not be obtained.
    Unknown,
    Recorded {
        days: RecordedDays,
        sensed: FocusCountBucket,
        quiet: FocusCountBucket,
        escalated: FocusCountBucket,
    },
}

/// Render one status-window line from the source's already aggregated buckets.
pub fn weekly_focus_counts_line(input: WeeklyFocusCountsInput) -> FocusCountsLine {
    let (kind, text) = match input {
        WeeklyFocusCountsInput::NoData => (FocusCountsKind::NoData, "近七日暂无记录。".into()),
        WeeklyFocusCountsInput::Unknown => (
            FocusCountsKind::Unknown,
            "暂时无法读取近七日的计数。".into(),
        ),
        WeeklyFocusCountsInput::Recorded {
            days: RecordedDays(days),
            sensed,
            quiet,
            escalated,
        } => (
            FocusCountsKind::Recorded,
            format!(
                "近七日记录到感知{sensed}轮、安静{quiet}次、升级{escalated}次（有记录 {days} 天）。"
            ),
        ),
    };
    FocusCountsLine { kind, text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_data_has_its_own_state_and_line() {
        let line = weekly_focus_counts_line(WeeklyFocusCountsInput::NoData);
        assert_eq!(line.kind, FocusCountsKind::NoData);
        assert_eq!(line.text, "近七日暂无记录。");
    }

    #[test]
    fn unreadable_has_its_own_state_and_line() {
        let line = weekly_focus_counts_line(WeeklyFocusCountsInput::Unknown);
        assert_eq!(line.kind, FocusCountsKind::Unknown);
        assert_eq!(line.text, "暂时无法读取近七日的计数。");
    }

    #[test]
    fn recorded_zeros_show_partial_coverage() {
        let zero = FocusCountBucket::from_capped_count(0).unwrap();
        let line = weekly_focus_counts_line(WeeklyFocusCountsInput::Recorded {
            days: RecordedDays::new(1).unwrap(),
            sensed: zero,
            quiet: zero,
            escalated: zero,
        });
        assert_eq!(line.kind, FocusCountsKind::Recorded);
        assert_eq!(
            line.text,
            "近七日记录到感知0轮、安静0次、升级0次（有记录 1 天）。"
        );
    }

    #[test]
    fn capped_counts_render_independently_with_full_coverage() {
        let capped = FocusCountBucket::from_capped_count(99).unwrap();
        let exact = FocusCountBucket::from_capped_count(98).unwrap();
        let small = FocusCountBucket::from_capped_count(2).unwrap();
        let line = weekly_focus_counts_line(WeeklyFocusCountsInput::Recorded {
            days: RecordedDays::new(7).unwrap(),
            sensed: capped,
            quiet: exact,
            escalated: small,
        });
        assert_eq!(line.kind, FocusCountsKind::Recorded);
        assert_eq!(
            line.text,
            "近七日记录到感知99+轮、安静98次、升级2次（有记录 7 天）。"
        );
    }

    #[test]
    fn recorded_days_must_be_within_the_seven_day_window() {
        for days in 0..=u8::MAX {
            assert_eq!(RecordedDays::new(days).is_some(), (1..=7).contains(&days));
        }
    }
}
