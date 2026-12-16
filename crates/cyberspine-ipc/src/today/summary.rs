//! One on-demand snapshot of the resident's Beijing-day timeline.

use super::{ActivitySegment, BEIJING_OFFSET_MS, DAY_MS, minute_of_day};
use crate::{Connector, ReadClient, Role, View};
use serde::{Deserialize, Serialize};

const MINUTE_MS: u64 = 60_000;
pub(crate) const METHOD: &str = "daily_activity_summary";
pub(crate) const MAX_REPLY: usize = 8 * 1024 * 1024;
// Even an alternating lock/unlock every poll needs two samples per kept span.
pub const MAX_SEGMENTS: usize = 48_000;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailySummary {
    captured_at_ms: i64,
    segments: Vec<ActivitySegment>,
    active_ms: u64,
    away_ms: u64,
    focus: Vec<usize>,
    interruptions: Vec<[usize; 2]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Active,
    Focus,
    Interruptions,
    Away,
    Longest,
}

pub enum Evidence<'a> {
    Segment(&'a ActivitySegment),
    Interruption(&'a [ActivitySegment]),
}

#[derive(PartialEq, Eq)]
pub enum SummaryState {
    Empty,
    Short,
    Ready,
}

impl DailySummary {
    /// The recorder supplies sorted, non-overlapping spans clipped to today.
    pub fn from_segments(captured_at_ms: i64, segments: Vec<ActivitySegment>) -> Self {
        let mut summary = Self {
            captured_at_ms,
            segments,
            active_ms: 0,
            away_ms: 0,
            focus: Vec::new(),
            interruptions: Vec::new(),
        };
        let mut lock_after: Option<usize> = None;
        for (index, segment) in summary.segments.iter().enumerate() {
            let prior = index.checked_sub(1).map(|index| &summary.segments[index]);
            let contiguous = prior.is_some_and(|prior| prior.end_ms() == segment.start_ms);
            if !contiguous {
                lock_after = None;
            }
            if segment.app.is_some() {
                summary.active_ms += segment.duration_ms;
                if segment.duration_ms >= 25 * MINUTE_MS {
                    summary.focus.push(index);
                }
                if let Some(before) = lock_after.take()
                    && segment.start_ms.abs_diff(summary.segments[before].end_ms()) < 15 * MINUTE_MS
                {
                    summary.interruptions.push([before, index]);
                }
            } else {
                summary.away_ms += segment.duration_ms;
                if contiguous && prior.is_some_and(|prior| prior.app.is_some()) {
                    lock_after = Some(index - 1);
                }
            }
        }
        // Stable ties preserve order of occurrence.
        summary
            .focus
            .sort_by_key(|&index| std::cmp::Reverse(summary.segments[index].duration_ms));
        summary.focus.truncate(3);
        summary
    }

    pub fn state(&self) -> SummaryState {
        if self.segments.is_empty() {
            SummaryState::Empty
        } else if self.active_ms < 60 * MINUTE_MS {
            SummaryState::Short
        } else {
            SummaryState::Ready
        }
    }

    pub fn captured_at_ms(&self) -> i64 {
        self.captured_at_ms
    }

    pub fn captured_time(&self) -> String {
        minute_of_day(self.captured_at_ms)
    }

    pub fn is_for_day_of(&self, unix_ms: i64) -> bool {
        let beijing_day = |ms: i64| ms.saturating_add(BEIJING_OFFSET_MS).div_euclid(DAY_MS);
        beijing_day(self.captured_at_ms) == beijing_day(unix_ms)
    }

    pub fn active_minutes(&self) -> u64 {
        self.active_ms / MINUTE_MS
    }

    pub fn active_ms(&self) -> u64 {
        self.active_ms
    }

    pub fn away_ms(&self) -> u64 {
        self.away_ms
    }

    pub fn evidence(&self, row: Row) -> Box<dyn Iterator<Item = Evidence<'_>> + '_> {
        match row {
            Row::Active | Row::Away => {
                Box::new(self.segments.iter().rev().filter_map(move |segment| {
                    (segment.app.is_some() == (row == Row::Active))
                        .then_some(Evidence::Segment(segment))
                }))
            }
            Row::Focus | Row::Longest => {
                let limit = if row == Row::Longest { 1 } else { 3 };
                Box::new(
                    self.focus
                        .iter()
                        .take(limit)
                        .filter_map(|&index| self.segments.get(index).map(Evidence::Segment)),
                )
            }
            Row::Interruptions => Box::new(self.interruptions.iter().rev().filter_map(
                |&[before, after]| {
                    self.segments
                        .get(before..=after)
                        .map(Evidence::Interruption)
                },
            )),
        }
    }

    pub fn suggestion(&self) -> Option<(String, Row)> {
        let Evidence::Segment(segment) = self.evidence(Row::Longest).next()? else {
            return None;
        };
        let app = segment.app.as_deref()?;
        if self.evidence(Row::Focus).filter(|item| {
            matches!(item, Evidence::Segment(segment) if segment.app.as_deref() == Some(app))
        }).count() == 3 {
            return Some((format!("今天最长的三段连续专注都在 {app}。"), Row::Focus));
        }
        Some((
            format!(
                "今天最长的连续专注是 {}–{} 的 {app}，{} 分钟。",
                minute_of_day(segment.start_ms),
                minute_of_day(segment.end_ms()),
                segment.duration_ms / MINUTE_MS,
            ),
            Row::Longest,
        ))
    }

    pub(crate) fn bounded(&self) -> bool {
        self.segments.len() <= MAX_SEGMENTS
            && self.focus.len() <= 3
            && self.interruptions.len() <= self.segments.len() / 2
    }
}

impl<C: Connector> ReadClient<C> {
    pub fn daily_activity_summary(&self) -> Option<DailySummary> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(METHOD, MAX_REPLY)? {
            View::DailyActivitySummary(summary) if summary.bounded() => Some(summary),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Midnight in Beijing.
    const START: i64 = 57_600_000;

    fn span(app: Option<&str>, start: i64, end: i64) -> ActivitySegment {
        ActivitySegment {
            app: app.map(str::to_owned),
            start_ms: START + start * MINUTE_MS as i64,
            duration_ms: (end - start) as u64 * MINUTE_MS,
        }
    }

    fn names(summary: &DailySummary, row: Row) -> Vec<&str> {
        summary
            .evidence(row)
            .map(|entry| match entry {
                Evidence::Segment(segment) => segment.app.as_deref().unwrap_or("lock"),
                Evidence::Interruption(_) => panic!("expected a segment"),
            })
            .collect()
    }

    #[test]
    fn rows_and_details_use_the_same_spans() {
        let summary = DailySummary::from_segments(
            START + 220 * MINUTE_MS as i64,
            vec![
                span(Some("A.exe"), 0, 25),
                span(None, 25, 28),
                span(None, 28, 30),
                span(Some("B.exe"), 30, 70),
                span(None, 70, 85), // Exactly 15 minutes.
                span(Some("C.exe"), 85, 115),
                span(None, 116, 118), // Missing coverage before the lock.
                span(Some("D.exe"), 118, 148),
                span(None, 148, 150), // Missing coverage after the lock.
                span(Some("E.exe"), 151, 175),
                span(None, 175, 180), // No return to active.
            ],
        );
        assert_eq!(summary.active_minutes(), 149);
        assert_eq!(summary.away_ms(), 29 * MINUTE_MS);
        for (row, total) in [
            (Row::Active, summary.active_ms()),
            (Row::Away, summary.away_ms()),
        ] {
            let evidence = summary
                .evidence(row)
                .map(|entry| match entry {
                    Evidence::Segment(segment) => {
                        assert_eq!(segment.app.is_some(), row == Row::Active);
                        segment.duration_ms
                    }
                    Evidence::Interruption(_) => panic!("expected a segment"),
                })
                .sum::<u64>();
            assert_eq!(evidence, total);
        }
        assert_eq!(names(&summary, Row::Focus), ["B.exe", "C.exe", "D.exe"]);
        assert_eq!(names(&summary, Row::Longest), ["B.exe"]);
        assert_eq!(
            summary.suggestion().as_ref().map(|(text, _)| text.as_str()),
            Some("今天最长的连续专注是 00:30–01:10 的 B.exe，40 分钟。")
        );
        let interruptions = summary.evidence(Row::Interruptions).collect::<Vec<_>>();
        let [Evidence::Interruption(group)] = interruptions.as_slice() else {
            panic!("expected one interruption");
        };
        assert_eq!(
            *group,
            [
                span(Some("A.exe"), 0, 25),
                span(None, 25, 28),
                span(None, 28, 30),
                span(Some("B.exe"), 30, 70),
            ]
        );
    }

    #[test]
    fn empty_short_and_full_without_a_focus_span_are_distinct() {
        let empty = DailySummary::from_segments(START, vec![]);
        assert!(empty.state() == SummaryState::Empty);
        let locked = DailySummary::from_segments(START, vec![span(None, 0, 70)]);
        assert!(locked.state() == SummaryState::Short);
        assert_eq!(locked.active_minutes(), 0);
        assert!(locked.evidence(Row::Active).next().is_none());
        let short = DailySummary::from_segments(START, vec![span(Some("A.exe"), 0, 59)]);
        assert!(short.state() == SummaryState::Short);
        assert_eq!(names(&short, Row::Active), ["A.exe"]);
        let ready = DailySummary::from_segments(
            START,
            vec![
                span(Some("A.exe"), 0, 20),
                span(Some("B.exe"), 20, 40),
                span(Some("C.exe"), 40, 60),
            ],
        );
        assert!(ready.state() == SummaryState::Ready);
        assert!(names(&ready, Row::Focus).is_empty());
        assert!(ready.suggestion().is_none());
        assert!(ready.evidence(Row::Interruptions).next().is_none());
    }

    #[test]
    fn repeated_app_suggestion_requires_three_qualifying_spans() {
        for third_duration in [24, 25] {
            let summary = DailySummary::from_segments(
                START,
                vec![
                    span(Some("A.exe"), 0, 30),
                    span(Some("A.exe"), 31, 57),
                    span(Some("A.exe"), 58, 58 + third_duration),
                ],
            );
            let (sentence, row) = summary.suggestion().unwrap();
            if third_duration == 25 {
                assert!(row == Row::Focus);
                assert_eq!(sentence, "今天最长的三段连续专注都在 A.exe。");
                assert_eq!(names(&summary, row), ["A.exe", "A.exe", "A.exe"]);
            } else {
                assert!(row == Row::Longest);
                assert_eq!(names(&summary, row), ["A.exe"]);
            }
        }
    }

    #[test]
    fn focus_includes_the_exact_threshold_and_leaves_missing_places_empty() {
        let summary = DailySummary::from_segments(
            START,
            vec![
                span(Some("A.exe"), 0, 25),
                span(Some("B.exe"), 25, 45),
                span(Some("C.exe"), 46, 61),
            ],
        );
        assert!(summary.state() == SummaryState::Ready);
        assert_eq!(names(&summary, Row::Focus), ["A.exe"]);
        assert!(summary.is_for_day_of(START + DAY_MS - 1));
        assert!(!summary.is_for_day_of(START + DAY_MS));
    }
}
