//! Resident status, situation, draft, daily focus and review feed displayed by the GPUI host.

use std::time::{Duration, Instant};

use crate::confirmation::card::feed::{
    ReviewDismissal, ReviewFeed, ReviewFeedItem, ReviewFeedView,
};
use crate::daily_focus::{DailyFocusInput, DailyFocusView};
use crate::escalation_draft::EscalationDraftSummary;
use crate::fluent_tokens::FluentTheme;
use crate::resident_status::{ResidentStatusCard, ResidentStatusInput};
use crate::situation::{SituationStatus, SituationView};

/// Allow brief gaps between updates while bounding how long a snapshot is current.
pub(crate) const STATUS_FRESHNESS_WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct StatusWindowInput {
    pub status: Option<ResidentStatusInput>,
    /// A successful read can still lack a resident situation assessment.
    pub situation: Option<SituationStatus>,
    pub escalation_draft: Option<EscalationDraftSummary>,
    /// `None` means the feed is unavailable or the read failed. An empty list is a successful read.
    pub reviews: Option<Vec<ReviewFeedItem>>,
    /// `None` means the summary is unavailable or the read failed. `NoData` is a successful read.
    pub daily_focus: Option<DailyFocusInput>,
}

#[derive(Debug, Default)]
pub struct StatusWindowSource {
    input: StatusWindowInput,
    received_at: Option<Instant>,
    previous_focus: Option<DailyFocusInput>,
}

impl StatusWindowSource {
    pub fn received(input: StatusWindowInput, received_at: Instant) -> Self {
        Self {
            input,
            received_at: Some(received_at),
            previous_focus: None,
        }
    }

    pub(crate) fn with_previous_focus(mut self, previous_focus: Option<DailyFocusInput>) -> Self {
        self.previous_focus = previous_focus;
        self
    }

    /// When a currently displayed snapshot will expire, for scheduling a redraw.
    pub fn fresh_until(&self, now: Instant) -> Option<Instant> {
        if self.input.status.is_none()
            && self.input.situation.is_none()
            && self.input.escalation_draft.is_none()
            && self.input.reviews.is_none()
            && self.input.daily_focus.is_none()
        {
            return None;
        }
        let received_at = self.received_at?;
        let expires_at = received_at.checked_add(STATUS_FRESHNESS_WINDOW)?;
        (received_at <= now && now < expires_at).then_some(expires_at)
    }

    pub fn daily_focus(&self, now: Instant) -> DailyFocusView {
        match self.input.daily_focus {
            Some(input) if self.fresh_until(now).is_some() => DailyFocusView::Current(input),
            Some(input) => DailyFocusView::Stale(input),
            None => self
                .previous_focus
                .map_or(DailyFocusView::Unavailable, DailyFocusView::Stale),
        }
    }

    pub fn situation(&self, now: Instant) -> SituationView {
        match self.input.situation {
            None => SituationView::Unavailable,
            Some(status) if self.fresh_until(now).is_some() => SituationView::Current(status),
            Some(_) => SituationView::Stale,
        }
    }

    pub fn escalation_draft_line(&self, now: Instant) -> Option<&'static str> {
        self.fresh_until(now)?;
        self.input
            .escalation_draft
            .map(EscalationDraftSummary::sentence)
    }

    pub fn resident(&self, now: Instant, theme: FluentTheme) -> ResidentStatusCard {
        let fresh_until = self.fresh_until(now);
        let status = fresh_until.and(self.input.status);
        // The focus summary and review feed use the same authenticated Ui endpoint.
        let connected = fresh_until.is_some()
            && (status.is_some()
                || self.input.reviews.is_some()
                || self.input.daily_focus.is_some());
        ResidentStatusCard::project_with_connection(status, connected, theme)
    }

    pub fn reviews(&self, now: Instant) -> ReviewFeedView {
        ReviewFeedView::project(match self.input.reviews.as_deref() {
            None => ReviewFeed::Unavailable,
            Some(items) if self.fresh_until(now).is_some() => ReviewFeed::Current(items),
            Some(_) => ReviewFeed::Stale,
        })
    }

    /// Recheck the card shown by the click handler against the latest fresh feed.
    pub fn can_dismiss(&self, dismissal: ReviewDismissal, now: Instant) -> bool {
        self.fresh_until(now).is_some()
            && self.input.reviews.as_deref().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.id == dismissal.id && item.kind == Some(dismissal.kind))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confirmation::ActionKind;
    use crate::confirmation::card::CardStatus;
    use crate::confirmation::card::feed::{ReviewItemId, ReviewRemainingBucket};
    use crate::daily_focus::{DailyFocusCountBucket, DailyFocusCountsInput};
    use crate::resident_status::{
        DraftAbsenceReason, LastEpisodeKind, PendingProposalBucket, PerceptionFreshness,
        ResidentState,
    };
    use crate::weekly_focus::{
        FocusCountBucket, FocusCountsKind, RecordedDays, WeeklyFocusCountsInput,
    };

    const STATUS: ResidentStatusInput = ResidentStatusInput {
        state: ResidentState::Running,
        pending_proposals: PendingProposalBucket::Zero,
        last_episode: LastEpisodeKind::Fact,
        perception_freshness: PerceptionFreshness::Unknown,
        draft_absence_reason: DraftAbsenceReason::Unknown,
        daily_counts: DailyFocusCountsInput::Unknown,
        weekly_counts: WeeklyFocusCountsInput::Unknown,
    };

    #[test]
    fn weekly_counts_distinguish_missing_no_data_and_recorded_days() {
        let now = Instant::now();
        let zero = FocusCountBucket::from_capped_count(0).unwrap();
        let unknown_text = "暂时无法读取近七日的计数。";
        let disconnected = StatusWindowSource::default()
            .resident(now, FluentTheme::Light)
            .weekly_counts_line;
        assert_eq!(disconnected.kind, FocusCountsKind::Unknown);
        assert_eq!(disconnected.text, unknown_text);

        for (weekly_counts, kind, text) in [
            (
                WeeklyFocusCountsInput::Unknown,
                FocusCountsKind::Unknown,
                unknown_text,
            ),
            (
                WeeklyFocusCountsInput::NoData,
                FocusCountsKind::NoData,
                "近七日暂无记录。",
            ),
            (
                WeeklyFocusCountsInput::Recorded {
                    days: RecordedDays::new(2).unwrap(),
                    sensed: FocusCountBucket::from_capped_count(99).unwrap(),
                    quiet: zero,
                    escalated: FocusCountBucket::from_capped_count(3).unwrap(),
                },
                FocusCountsKind::Recorded,
                "近七日记录到感知99+轮、安静0次、升级3次（有记录 2 天）。",
            ),
            (
                WeeklyFocusCountsInput::Recorded {
                    days: RecordedDays::new(1).unwrap(),
                    sensed: zero,
                    quiet: zero,
                    escalated: zero,
                },
                FocusCountsKind::Recorded,
                "近七日记录到感知0轮、安静0次、升级0次（有记录 1 天）。",
            ),
        ] {
            let source = StatusWindowSource::received(
                StatusWindowInput {
                    status: Some(ResidentStatusInput {
                        weekly_counts,
                        ..STATUS
                    }),
                    ..Default::default()
                },
                now,
            );
            let current = source.resident(now, FluentTheme::Light).weekly_counts_line;
            assert_eq!(current.kind, kind);
            assert_eq!(current.text, text);

            let expired = source
                .resident(now + STATUS_FRESHNESS_WINDOW, FluentTheme::Light)
                .weekly_counts_line;
            assert_eq!(expired.kind, FocusCountsKind::Unknown);
            assert_eq!(expired.text, unknown_text);
        }
    }

    #[test]
    fn expired_resident_snapshot_displays_disconnected_over_reported_status() {
        let now = Instant::now();
        let input = ResidentStatusInput {
            perception_freshness: PerceptionFreshness::Stale,
            draft_absence_reason: DraftAbsenceReason::Expired,
            daily_counts: DailyFocusCountsInput::Recorded {
                sensed: DailyFocusCountBucket::from_count_and_cap(99, true).unwrap(),
                quiet: DailyFocusCountBucket::from_count_and_cap(98, false).unwrap(),
                escalated: DailyFocusCountBucket::from_count_and_cap(0, false).unwrap(),
            },
            ..STATUS
        };
        let source = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(input),
                ..Default::default()
            },
            now,
        );
        let deadline = now + STATUS_FRESHNESS_WINDOW;
        assert_eq!(
            source.resident(now, FluentTheme::Light).lines[3],
            "感知 · 已有一段时间未更新"
        );
        assert_eq!(
            source.resident(deadline, FluentTheme::Light).lines[3],
            "感知 · 未连接"
        );
        assert_eq!(
            source.resident(now, FluentTheme::Light).lines[4],
            "草案 · 已过期"
        );
        assert_eq!(
            source.resident(deadline, FluentTheme::Light).lines[4],
            "草案 · 未连接"
        );
        assert_eq!(
            source
                .resident(now, FluentTheme::Light)
                .daily_counts_line
                .text,
            "今天记录到感知99+轮、安静98次、升级0次。"
        );
        assert_eq!(
            source
                .resident(deadline, FluentTheme::Light)
                .daily_counts_line
                .text,
            "暂时无法读取今天的计数。"
        );
    }

    #[test]
    fn feed_distinguishes_empty_unavailable_and_stale_independently_of_status() {
        let received_at = Instant::now();
        let empty = StatusWindowSource::received(
            StatusWindowInput {
                reviews: Some(Vec::new()),
                ..StatusWindowInput::default()
            },
            received_at,
        );
        let unavailable = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(STATUS),
                ..StatusWindowInput::default()
            },
            received_at,
        );
        let deadline = received_at + STATUS_FRESHNESS_WINDOW;

        assert_eq!(empty.fresh_until(received_at), Some(deadline));
        assert_eq!(empty.fresh_until(deadline), None);
        assert_eq!(
            empty.resident(received_at, FluentTheme::Light).lines[0],
            "连接状态 · 已连接（常驻状态暂不可用）"
        );
        assert_eq!(
            empty
                .resident(received_at, FluentTheme::Light)
                .daily_counts_line
                .text,
            "暂时无法读取今天的计数。"
        );
        assert_eq!(
            unavailable.resident(received_at, FluentTheme::Light).lines[0],
            "运行状态 · 运行中"
        );
        assert_eq!(
            unavailable.resident(deadline, FluentTheme::Light).lines[0],
            "连接状态 · 未连接"
        );
        for (source, now, status) in [
            (&empty, received_at, CardStatus::NoPending),
            (&unavailable, received_at, CardStatus::Unavailable),
            (&unavailable, deadline, CardStatus::Unavailable),
            (&empty, deadline, CardStatus::Stale),
        ] {
            let reviews = source.reviews(now);
            assert_eq!(reviews.status(), status);
            assert!(reviews.cards().is_empty());
        }
    }

    #[test]
    fn live_focus_confirms_connection_with_status_and_reviews_unavailable() {
        use crate::daily_focus::{FocusDurationBucket, FocusInterruptionBucket};

        let now = Instant::now();
        let focus = DailyFocusInput::Summarized {
            total_focus: Some(FocusDurationBucket::OneToFiveMinutes),
            longest_stretch: Some(FocusDurationBucket::UnderMinute),
            interruptions: FocusInterruptionBucket::Few,
            has_unknown_gaps: false,
        };
        let source = StatusWindowSource::received(
            StatusWindowInput {
                daily_focus: Some(focus),
                ..Default::default()
            },
            now,
        );
        assert_eq!(source.daily_focus(now), DailyFocusView::Current(focus));
        assert_eq!(source.reviews(now).status(), CardStatus::Unavailable);
        assert_eq!(
            source.resident(now, FluentTheme::Light).lines,
            [
                "连接状态 · 已连接（常驻状态暂不可用）",
                "待审核请求 · 暂不可用",
                "最近活动 · 暂不可用",
                "感知 · 暂不可用",
                "草案 · 暂不可用",
            ]
        );
        let expired = now + STATUS_FRESHNESS_WINDOW;
        assert_eq!(source.daily_focus(expired), DailyFocusView::Stale(focus));
        assert_eq!(
            source.resident(expired, FluentTheme::Light).lines[0],
            "连接状态 · 未连接"
        );
    }

    #[test]
    fn focus_no_data_expires_and_is_distinct_from_unavailable() {
        let now = Instant::now();
        let deadline = now + STATUS_FRESHNESS_WINDOW;
        let empty = StatusWindowSource::received(
            StatusWindowInput {
                daily_focus: Some(DailyFocusInput::NoData),
                ..StatusWindowInput::default()
            },
            now,
        );
        let unavailable = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(STATUS),
                ..StatusWindowInput::default()
            },
            now,
        );

        assert_eq!(empty.fresh_until(now), Some(deadline));
        assert_eq!(empty.fresh_until(deadline), None);
        assert_eq!(
            empty.daily_focus(now).sentence(),
            "今天的专注情况暂无数据。"
        );
        assert_eq!(unavailable.daily_focus(now), DailyFocusView::Unavailable);
        assert_eq!(
            unavailable.daily_focus(now).sentence(),
            "暂时无法读取今天的专注摘要。"
        );
        assert_eq!(
            empty.daily_focus(deadline),
            DailyFocusView::Stale(DailyFocusInput::NoData)
        );
        assert_eq!(
            empty.daily_focus(deadline).sentence(),
            "专注摘要已过期，上次读到的是“今天的专注情况暂无数据”。"
        );
    }

    #[test]
    fn situation_reports_each_resident_telemetry_reason() {
        use SituationStatus::*;
        let now = Instant::now();
        let deadline = now + STATUS_FRESHNESS_WINDOW;
        for (status, sentence) in [
            (UnjudgedEmptyTelemetry, "还没判断，还没收到读数。"),
            (UnjudgedUnavailableTelemetry, "还没判断，读数不可用。"),
            (UnjudgedStaleTelemetry, "还没判断，读数已过期。"),
        ] {
            let source = StatusWindowSource::received(
                StatusWindowInput {
                    situation: Some(status),
                    ..StatusWindowInput::default()
                },
                now,
            );
            assert_eq!(source.fresh_until(now), Some(deadline));
            assert_eq!(source.situation(now).sentence(), sentence);
            assert_eq!(
                source.situation(deadline).sentence(),
                "上次的情况判断已过期。"
            );
        }
    }

    #[test]
    fn situation_keeps_unavailable_and_the_four_decisions_distinct() {
        use SituationStatus::*;
        let now = Instant::now();
        for (situation, sentence) in [
            (Some(QuietContextClear), "情况平稳，暂时无需提醒。"),
            (Some(WatchOfflineObserved), "继续观察，刚发现网络断开。"),
            (Some(EscalateOfflineSustained), "需要留意，网络已持续断开。"),
            (Some(UnjudgedUnavailableTelemetry), "还没判断，读数不可用。"),
            (None, "暂时无法读取情况判断。"),
        ] {
            let source = StatusWindowSource::received(
                StatusWindowInput {
                    status: Some(STATUS),
                    situation,
                    ..StatusWindowInput::default()
                },
                now,
            );
            assert_eq!(source.situation(now).sentence(), sentence);
        }
        assert_eq!(
            StatusWindowSource::default().situation(now),
            SituationView::Unavailable
        );
    }

    #[test]
    fn draft_line_requires_a_fresh_draft() {
        use crate::escalation_draft::{
            EscalationDraftCategory, EscalationDraftReason, EscalationDurationBucket::*,
        };

        let now = Instant::now();
        let deadline = now + STATUS_FRESHNESS_WINDOW;
        for (duration, expected) in [
            (UnderOneMinute, "网络已持续断开，本地已备好情况说明草案。"),
            (OneMinuteOrMore, "已离线较久，本地已备好情况说明草案。"),
        ] {
            let source = StatusWindowSource::received(
                StatusWindowInput {
                    escalation_draft: Some(EscalationDraftSummary {
                        category: EscalationDraftCategory::Escalate,
                        reason: EscalationDraftReason::OfflineSustained,
                        duration,
                    }),
                    ..StatusWindowInput::default()
                },
                now,
            );
            assert_eq!(source.fresh_until(now), Some(deadline));
            assert_eq!(source.escalation_draft_line(now), Some(expected));
            assert_eq!(source.escalation_draft_line(deadline), None);
        }

        let judged = StatusWindowSource::received(
            StatusWindowInput {
                situation: Some(SituationStatus::EscalateOfflineSustained),
                ..StatusWindowInput::default()
            },
            now,
        );
        assert_eq!(judged.escalation_draft_line(now), None);
        assert_eq!(
            StatusWindowSource::default().escalation_draft_line(now),
            None
        );
    }

    #[test]
    fn dismissal_requires_the_selected_item_in_a_fresh_feed() {
        let received_at = Instant::now();
        let item = ReviewFeedItem {
            id: ReviewItemId(8),
            kind: Some(ActionKind::OpenWorkspace),
            remaining: ReviewRemainingBucket::OneMinuteOrLess,
        };
        let source = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(STATUS),
                reviews: Some(vec![item]),
                ..StatusWindowInput::default()
            },
            received_at,
        );
        let dismissal = source.reviews(received_at).cards()[0].dismissal().unwrap();
        assert!(source.can_dismiss(dismissal, received_at));
        assert!(!source.can_dismiss(
            ReviewDismissal {
                id: ReviewItemId(9),
                ..dismissal
            },
            received_at,
        ));
        let deadline = received_at + STATUS_FRESHNESS_WINDOW;
        assert!(!source.can_dismiss(dismissal, deadline));
        assert!(source.reviews(deadline).cards().is_empty());
    }
}
