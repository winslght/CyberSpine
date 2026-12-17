//! Freshness and display projections for the WinUI overview.

use std::time::{Duration, Instant};

use crate::escalation_draft::EscalationDraftSummary;
use crate::fluent_tokens::FluentTheme;
use crate::resident_status::{
    ConnectionStatus, DraftAbsenceReason, PerceptionFreshness, ResidentStatusCard,
    ResidentStatusEvidence, ResidentStatusInput,
};
use crate::situation::{SituationStatus, SituationView};

/// Allow brief gaps between updates while bounding how long a snapshot is current.
pub(crate) const STATUS_FRESHNESS_WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct StatusWindowInput {
    pub status: Option<ResidentStatusInput>,
    /// A successful read can still lack a resident situation assessment.
    pub situation: Option<SituationStatus>,
    pub escalation_draft: Option<EscalationDraftSummary>,
}

impl StatusWindowInput {
    fn has_reply(&self) -> bool {
        self.status.is_some() || self.situation.is_some() || self.escalation_draft.is_some()
    }
}

#[derive(Debug, Default)]
struct StatusHistory {
    connected: bool,
    resident: ResidentStatusEvidence,
    situation: bool,
}

#[derive(Debug, Default)]
pub struct StatusWindowSource {
    input: StatusWindowInput,
    received_at: Option<Instant>,
    history: StatusHistory,
}

impl StatusWindowSource {
    pub fn received(input: StatusWindowInput, received_at: Instant) -> Self {
        let mut source = Self {
            input,
            received_at: Some(received_at),
            history: StatusHistory::default(),
        };
        source.record_evidence();
        source
    }

    fn record_evidence(&mut self) {
        let has_draft_summary = self.draft_summary().is_some();
        self.history.connected |= self.input.has_reply();
        self.history
            .resident
            .record(self.input.status, has_draft_summary);
        self.history.situation |= self.input.situation.is_some();
    }

    /// When a currently displayed snapshot will expire, for scheduling a redraw.
    pub fn fresh_until(&self, now: Instant) -> Option<Instant> {
        if !self.input.has_reply() {
            return None;
        }
        let received_at = self.received_at?;
        let expires_at = received_at.checked_add(STATUS_FRESHNESS_WINDOW)?;
        (received_at <= now && now < expires_at).then_some(expires_at)
    }

    pub fn connection(&self, now: Instant) -> ConnectionStatus {
        if self.fresh_until(now).is_some() {
            ConnectionStatus::Connected
        } else if self.history.connected {
            ConnectionStatus::Stale
        } else {
            ConnectionStatus::Unavailable
        }
    }

    pub fn situation(&self, now: Instant) -> SituationView {
        match (self.connection(now), self.input.situation) {
            (ConnectionStatus::Connected, Some(_))
                if self.input.status.is_some_and(|status| {
                    status.perception_freshness == PerceptionFreshness::Stale
                }) =>
            {
                SituationView::StalePerception
            }
            (ConnectionStatus::Connected, Some(status)) => SituationView::Current(status),
            (ConnectionStatus::Stale, _) if self.history.situation => SituationView::Stale,
            _ => SituationView::Unavailable,
        }
    }

    fn draft_summary(&self) -> Option<EscalationDraftSummary> {
        if self.input.status.is_some_and(|status| {
            matches!(
                status.draft_absence_reason,
                DraftAbsenceReason::NoDraft | DraftAbsenceReason::Expired
            )
        }) {
            return None;
        }
        self.input.escalation_draft
    }

    pub fn escalation_draft_line(&self, now: Instant) -> Option<&'static str> {
        self.fresh_until(now)?;
        self.draft_summary().map(EscalationDraftSummary::sentence)
    }

    pub fn resident(&self, now: Instant, theme: FluentTheme) -> ResidentStatusCard {
        let connection = self.connection(now);
        let current = connection == ConnectionStatus::Connected;
        ResidentStatusCard::project_with_connection(
            current.then_some(self.input.status).flatten(),
            connection,
            current && self.draft_summary().is_some(),
            self.history.resident,
            theme,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daily_focus::{DailyFocusCountBucket, DailyFocusCountsInput};
    use crate::resident_status::{LastEpisodeKind, PendingProposalBucket, ResidentState};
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
                "近七天判断99+轮、不用打扰0次、需要再判断3次（有记录 2 天）。",
            ),
            (
                WeeklyFocusCountsInput::Recorded {
                    days: RecordedDays::new(1).unwrap(),
                    sensed: zero,
                    quiet: zero,
                    escalated: zero,
                },
                FocusCountsKind::Recorded,
                "近七天判断0轮、不用打扰0次、需要再判断0次（有记录 1 天）。",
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
            if kind == FocusCountsKind::Unknown {
                assert_eq!(expired.kind, FocusCountsKind::Unknown);
                assert_eq!(expired.text, unknown_text);
            } else {
                assert_eq!(expired.kind, FocusCountsKind::Stale);
                assert_eq!(expired.text, "暂未读到近七日计数。");
            }
        }
    }

    #[test]
    fn expired_resident_snapshot_does_not_present_old_values_as_current() {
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
            "记录 · 已有一段时间未更新"
        );
        assert_eq!(
            source.resident(deadline, FluentTheme::Light).lines[3],
            "记录 · 状态待确认"
        );
        assert_eq!(
            source.resident(now, FluentTheme::Light).lines[4],
            "情况说明 · 暂无当前说明"
        );
        assert_eq!(
            source.resident(deadline, FluentTheme::Light).lines[4],
            "情况说明 · 暂无数据"
        );
        assert_eq!(
            source
                .resident(now, FluentTheme::Light)
                .daily_counts_line
                .text,
            "今天判断99+轮、不用打扰98次、需要再判断0次。"
        );
        let old_counts = source
            .resident(deadline, FluentTheme::Light)
            .daily_counts_line;
        assert_eq!(old_counts.kind, FocusCountsKind::Stale);
        assert_eq!(old_counts.text, "暂未读到今天的计数。");
    }

    #[test]
    fn situation_reports_each_resident_telemetry_reason() {
        use SituationStatus::*;
        let now = Instant::now();
        let deadline = now + STATUS_FRESHNESS_WINDOW;
        for (status, sentence) in [
            (UnjudgedEmptyTelemetry, "还没判断，还没收到读数。"),
            (UnjudgedUnavailableTelemetry, "还没判断，读数不可用。"),
            (UnjudgedStaleTelemetry, "还没判断，暂未读到当前的使用情况。"),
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
                "暂未读到当前的情况判断。"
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
            (UnderOneMinute, "网络已断开一段时间，已准备一份情况说明。"),
            (OneMinuteOrMore, "已离线较久，已准备一份情况说明。"),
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
            assert_eq!(
                source.resident(now, FluentTheme::Light).lines[4],
                "情况说明 · 已准备好"
            );
            assert_eq!(source.escalation_draft_line(deadline), None);
            assert_eq!(
                source.resident(deadline, FluentTheme::Light).lines[4],
                "情况说明 · 暂无数据"
            );

            let expired = StatusWindowSource::received(
                StatusWindowInput {
                    status: Some(ResidentStatusInput {
                        draft_absence_reason: DraftAbsenceReason::Expired,
                        ..STATUS
                    }),
                    ..source.input
                },
                now,
            );
            assert_eq!(expired.escalation_draft_line(now), None);
            assert_eq!(
                expired.resident(now, FluentTheme::Light).lines[4],
                "情况说明 · 暂无当前说明"
            );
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
    fn live_transport_does_not_refresh_a_situation_when_the_perception_heartbeat_is_stale() {
        let now = Instant::now();
        let source = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(ResidentStatusInput {
                    perception_freshness: PerceptionFreshness::Stale,
                    ..STATUS
                }),
                situation: Some(SituationStatus::WatchDismissalCooldown),
                ..Default::default()
            },
            now,
        );
        assert_eq!(source.connection(now), ConnectionStatus::Connected);
        assert_eq!(source.situation(now), SituationView::StalePerception);
    }
}
