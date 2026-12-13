//! Presentation of daily focus durations and recorded activity counts.

use std::fmt;

/// A count already capped by the source. The cap represents 99 or more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DailyFocusCountBucket(u8);

impl DailyFocusCountBucket {
    const CAP: u8 = 99;

    /// Values above the source cap are invalid.
    pub fn from_capped_count(count: u8) -> Option<Self> {
        (count <= Self::CAP).then_some(Self(count))
    }
}

impl fmt::Display for DailyFocusCountBucket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == Self::CAP {
            f.write_str("99+")
        } else {
            fmt::Display::fmt(&self.0, f)
        }
    }
}

/// Evidence available for today's recorded activity counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DailyFocusCountsInput {
    /// The source reported no records for the day.
    NoData,
    /// The counts could not be obtained.
    Unknown,
    Recorded {
        sensed: DailyFocusCountBucket,
        quiet: DailyFocusCountBucket,
        escalated: DailyFocusCountBucket,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DailyFocusCountsKind {
    NoData,
    Unknown,
    Recorded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DailyFocusCountsLine {
    pub kind: DailyFocusCountsKind,
    pub text: String,
}

/// Render the recorded counts as a single line for the status window.
pub fn daily_focus_counts_line(input: DailyFocusCountsInput) -> DailyFocusCountsLine {
    let (kind, text) = match input {
        DailyFocusCountsInput::NoData => (DailyFocusCountsKind::NoData, "今天暂无记录。".into()),
        DailyFocusCountsInput::Unknown => (
            DailyFocusCountsKind::Unknown,
            "暂时无法读取今天的计数。".into(),
        ),
        DailyFocusCountsInput::Recorded {
            sensed,
            quiet,
            escalated,
        } => (
            DailyFocusCountsKind::Recorded,
            format!("今天记录到感知{sensed}轮、安静{quiet}次、升级{escalated}次。"),
        ),
    };
    DailyFocusCountsLine { kind, text }
}

/// The bucket of a positive, conservatively credited duration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDurationBucket {
    UnderMinute,
    OneToFiveMinutes,
    FiveToThirtyMinutes,
    ThirtyMinutesOrMore,
}

impl FocusDurationBucket {
    fn confirmed_duration(self) -> &'static str {
        match self {
            Self::UnderMinute => "有记录，但尚无法确认是否达到1分钟",
            Self::OneToFiveMinutes => "至少有1分钟",
            Self::FiveToThirtyMinutes => "至少有5分钟",
            Self::ThirtyMinutesOrMore => "至少有30分钟",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusInterruptionBucket {
    None,
    /// One to three observed interruptions.
    Few,
    /// Four or more observed interruptions.
    Many,
}

/// UI-local mirror of the daily buckets for the day selected by the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DailyFocusInput {
    NoData,
    Summarized {
        /// None means zero focus duration could be credited.
        total_focus: Option<FocusDurationBucket>,
        /// None means zero uninterrupted stretch duration could be credited.
        longest_stretch: Option<FocusDurationBucket>,
        interruptions: FocusInterruptionBucket,
        has_unknown_gaps: bool,
    },
}

/// Freshness of the focus sentence shown in the status window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DailyFocusView {
    Current(DailyFocusInput),
    Unavailable,
    Stale(DailyFocusInput),
}

impl DailyFocusView {
    pub fn sentence(self) -> String {
        match self {
            Self::Current(input) => daily_focus_sentence(input),
            Self::Unavailable => "暂时无法读取今天的专注摘要。".into(),
            Self::Stale(input) => format!(
                "专注摘要已过期，上次读到的是“{}”。",
                daily_focus_sentence(input).trim_end_matches('。')
            ),
        }
    }
}

/// Render today's summary as one sentence using only supplied evidence.
pub fn daily_focus_sentence(input: DailyFocusInput) -> String {
    let DailyFocusInput::Summarized {
        total_focus,
        longest_stretch,
        interruptions,
        has_unknown_gaps,
    } = input
    else {
        return "今天的专注情况暂无数据。".into();
    };

    let mut sentence = if let Some(total) = total_focus {
        let mut focus = format!("今天的累计专注时间{}", total.confirmed_duration());
        if let Some(longest) = longest_stretch {
            focus.push_str("，最长的一段连续专注时间");
            focus.push_str(longest.confirmed_duration());
        }
        focus
    } else {
        "今天没有可确认的专注时长".into()
    };
    sentence.push_str(match interruptions {
        FocusInterruptionBucket::None => "，未记录到中断",
        FocusInterruptionBucket::Few => "，记录到1至3次中断",
        FocusInterruptionBucket::Many => "，记录到至少4次中断",
    });
    if has_unknown_gaps {
        sentence.push_str("，但记录覆盖不完整");
    }
    sentence.push('。');
    sentence
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_counts_no_data_has_its_own_state_and_line() {
        let line = daily_focus_counts_line(DailyFocusCountsInput::NoData);
        assert_eq!(line.kind, DailyFocusCountsKind::NoData);
        assert_eq!(line.text, "今天暂无记录。");
    }

    #[test]
    fn daily_counts_unknown_has_its_own_state_and_line() {
        let line = daily_focus_counts_line(DailyFocusCountsInput::Unknown);
        assert_eq!(line.kind, DailyFocusCountsKind::Unknown);
        assert_eq!(line.text, "暂时无法读取今天的计数。");
    }

    #[test]
    fn daily_counts_render_recorded_zeros() {
        let zero = DailyFocusCountBucket::from_capped_count(0).unwrap();
        let line = daily_focus_counts_line(DailyFocusCountsInput::Recorded {
            sensed: zero,
            quiet: zero,
            escalated: zero,
        });
        assert_eq!(line.kind, DailyFocusCountsKind::Recorded);
        assert_eq!(line.text, "今天记录到感知0轮、安静0次、升级0次。");
    }

    #[test]
    fn daily_counts_render_each_bucket_independently() {
        let capped = DailyFocusCountBucket::from_capped_count(99).unwrap();
        let exact = DailyFocusCountBucket::from_capped_count(98).unwrap();
        let small = DailyFocusCountBucket::from_capped_count(2).unwrap();
        let line = daily_focus_counts_line(DailyFocusCountsInput::Recorded {
            sensed: capped,
            quiet: exact,
            escalated: small,
        });
        assert_eq!(line.kind, DailyFocusCountsKind::Recorded);
        assert_eq!(line.text, "今天记录到感知99+轮、安静98次、升级2次。");
    }

    #[test]
    fn daily_count_bucket_rejects_values_above_the_source_cap() {
        assert_eq!(DailyFocusCountBucket::from_capped_count(100), None);
    }

    #[test]
    fn no_data_is_explicit() {
        assert_eq!(
            daily_focus_sentence(DailyFocusInput::NoData),
            "今天的专注情况暂无数据。"
        );
    }

    #[test]
    fn a_gap_is_disclosed_alongside_observed_buckets() {
        for (has_unknown_gaps, expected) in [
            (
                false,
                "今天的累计专注时间至少有30分钟，最长的一段连续专注时间至少有5分钟，记录到1至3次中断。",
            ),
            (
                true,
                "今天的累计专注时间至少有30分钟，最长的一段连续专注时间至少有5分钟，记录到1至3次中断，但记录覆盖不完整。",
            ),
        ] {
            assert_eq!(
                daily_focus_sentence(DailyFocusInput::Summarized {
                    total_focus: Some(FocusDurationBucket::ThirtyMinutesOrMore),
                    longest_stretch: Some(FocusDurationBucket::FiveToThirtyMinutes),
                    interruptions: FocusInterruptionBucket::Few,
                    has_unknown_gaps,
                }),
                expected,
            );
        }
    }

    #[test]
    fn zero_credit_makes_no_focus_claim_even_with_a_stretch_bucket() {
        for longest_stretch in [None, Some(FocusDurationBucket::UnderMinute)] {
            assert_eq!(
                daily_focus_sentence(DailyFocusInput::Summarized {
                    total_focus: None,
                    longest_stretch,
                    interruptions: FocusInterruptionBucket::None,
                    has_unknown_gaps: true,
                }),
                "今天没有可确认的专注时长，未记录到中断，但记录覆盖不完整。",
            );
        }
    }
}
