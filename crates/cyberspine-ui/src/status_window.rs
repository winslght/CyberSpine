//! Resident status, situation, draft, daily focus and review feed displayed by the GPUI host.

mod review;

pub use review::ReviewInteraction;

use cyberspine_sensing::screen::{ScreenReason, ScreenStatus};
use std::time::{Duration, Instant};

use crate::confirmation::card::feed::{
    ReviewDismissal, ReviewFeed, ReviewFeedItem, ReviewFeedView, ReviewItemId,
};
use crate::daily_focus::{DailyFocusInput, DailyFocusView};
use crate::escalation_draft::EscalationDraftSummary;
use crate::fluent_tokens::FluentTheme;
use crate::resident_status::{
    ConnectionStatus, DraftAbsenceReason, PerceptionFreshness, ResidentState, ResidentStatusCard,
    ResidentStatusEvidence, ResidentStatusInput,
};
use crate::situation::{SituationStatus, SituationView};

/// Allow brief gaps between updates while bounding how long a snapshot is current.
pub(crate) const STATUS_FRESHNESS_WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct StatusWindowInput {
    /// A successful probe when the data reads did not establish a connection.
    pub probe_confirmed: bool,
    pub status: Option<ResidentStatusInput>,
    /// A successful read can still lack a resident situation assessment.
    pub situation: Option<SituationStatus>,
    pub escalation_draft: Option<EscalationDraftSummary>,
    /// `None` means the feed is unavailable or the read failed. An empty list is a successful read.
    pub reviews: Option<Vec<ReviewFeedItem>>,
    pub action_receipts: Option<Vec<ActionReceiptLine>>,
    pub judgements: Option<Vec<String>>,
    pub overview: Option<crate::overview::Overview>,
    pub today: Option<Vec<String>>,
    /// `None` means the summary is unavailable or the read failed. `NoData` is a successful read.
    pub daily_focus: Option<DailyFocusInput>,
    pub screen: Option<ScreenStatus>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ActionReceiptLine {
    pub proposal_id: u128,
    pub time: String,
    pub action: crate::confirmation::ActionKind,
    pub outcome: &'static str,
    pub succeeded: bool,
}

impl StatusWindowInput {
    fn has_reply(&self) -> bool {
        self.probe_confirmed
            || self.status.is_some()
            || self.situation.is_some()
            || self.escalation_draft.is_some()
            || self.reviews.is_some()
            || self.action_receipts.is_some()
            || self.judgements.is_some()
            || self.overview.is_some()
            || self.today.is_some()
            || self.daily_focus.is_some()
            || self.screen.is_some()
    }
}

/// Keep just enough history to distinguish expiration from an initial missing read.
/// Past review items and draft details cannot be acted on and need no copy here.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct StatusHistory {
    connected: bool,
    resident: ResidentStatusEvidence,
    situation: bool,
    reviews: bool,
    daily_focus: Option<DailyFocusInput>,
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

    pub(crate) fn with_history(mut self, history: &mut StatusHistory) -> Self {
        self.history = *history;
        self.record_evidence();
        *history = self.history;
        self
    }

    fn record_evidence(&mut self) {
        let has_draft_summary = self.draft_summary().is_some();
        self.history.connected |= self.input.has_reply();
        self.history
            .resident
            .record(self.input.status, has_draft_summary);
        self.history.situation |= self.input.situation.is_some();
        self.history.reviews |= self.input.reviews.is_some();
        self.history.daily_focus = self.input.daily_focus.or(self.history.daily_focus);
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

    pub fn daily_focus(&self, now: Instant) -> DailyFocusView {
        match self.input.daily_focus {
            Some(input) if self.fresh_until(now).is_some() => DailyFocusView::Current(input),
            Some(input) => DailyFocusView::Stale(input),
            None => self
                .history
                .daily_focus
                .map_or(DailyFocusView::Unavailable, DailyFocusView::Stale),
        }
    }

    pub fn overview(&self, now: Instant) -> Option<&crate::overview::Overview> {
        self.fresh_until(now)?;
        self.input.overview.as_ref()
    }

    pub fn today_lines(&self, now: Instant) -> &[String] {
        self.fresh_until(now)
            .and(self.input.today.as_deref())
            .unwrap_or_default()
    }

    pub fn screen_lines(&self, now: Instant) -> Vec<String> {
        let status = self.fresh_until(now).and(self.input.screen.as_ref());
        let message = match status {
            None => "暂时无法读取屏幕摘要。",
            Some(ScreenStatus::Disabled) => "屏幕摘要未启用。",
            Some(ScreenStatus::Waiting) => "暂无屏幕摘要，等待前台窗口或内容变化。",
            Some(ScreenStatus::Unavailable { reason }) => screen_reason(*reason),
            Some(ScreenStatus::Observed { summary, .. }) => {
                let application = summary.application.as_deref().unwrap_or("应用未知");
                let title = summary.title.as_deref().unwrap_or("无可读窗口标题");
                let mut lines = vec![format!("{application} · {title}")];
                if summary.controls.is_empty() {
                    lines.push(
                        if summary.partial {
                            "本次扫描尚未读到可见控件。"
                        } else {
                            "应用未报告可见控件。"
                        }
                        .into(),
                    );
                } else {
                    let types = summary
                        .controls
                        .keys()
                        .map(|kind| kind.label())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    lines.push(types);
                }
                if !summary.fragments.is_empty() {
                    lines.push(summary.fragments.join(" · "));
                }
                if summary.partial {
                    lines.push("本次仅取得部分窗口结构。".into());
                }
                return lines;
            }
        };
        vec![message.into()]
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

    pub fn reviews(&self, now: Instant) -> ReviewFeedView {
        ReviewFeedView::project(
            match (self.connection(now), self.input.reviews.as_deref()) {
                (ConnectionStatus::Connected, Some(items)) => ReviewFeed::Current(items),
                (ConnectionStatus::Stale, _) if self.history.reviews => ReviewFeed::Stale,
                _ => ReviewFeed::Unavailable,
            },
        )
    }

    pub fn judgements(&self, now: Instant) -> Option<&[String]> {
        self.fresh_until(now)?;
        self.input.judgements.as_deref()
    }

    pub fn action_receipts(&self, now: Instant) -> Option<&[ActionReceiptLine]> {
        self.fresh_until(now)?;
        self.input.action_receipts.as_deref()
    }

    fn approval_item(&self, now: Instant) -> Option<ReviewItemId> {
        self.fresh_until(now)?;
        if self.is_paused(now) {
            return None;
        }
        // The workspace resident holds one review. Fail closed on an ambiguous feed.
        match self.input.reviews.as_deref()? {
            [item] if item.approve_enabled && item.kind.is_some() => Some(item.id),
            _ => None,
        }
    }

    /// Recheck the card shown by the click handler against the latest fresh feed.
    pub fn can_dismiss(&self, dismissal: ReviewDismissal, now: Instant) -> bool {
        self.fresh_until(now).is_some()
            && !self.is_paused(now)
            && self.input.reviews.as_deref().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.id == dismissal.id && item.kind == Some(dismissal.kind))
            })
    }

    fn is_paused(&self, now: Instant) -> bool {
        self.fresh_until(now).is_some()
            && self
                .input
                .status
                .is_some_and(|status| status.state == ResidentState::Paused)
    }
}

fn screen_reason(reason: ScreenReason) -> &'static str {
    match reason {
        ScreenReason::SessionLocked => "Windows 会话已锁定。",
        ScreenReason::SessionUnknown => "无法确认 Windows 会话已解锁。",
        ScreenReason::ResidentPaused => "后台记录已暂停。",
        ScreenReason::ResidentUnavailable => "后台记录暂不可用。",
        ScreenReason::NoForeground => "暂无可读取的前台窗口。",
        ScreenReason::UiaUnavailable => "Windows UI Automation 不可用。",
        ScreenReason::WindowUnreadable => "当前窗口的 UI Automation 提供程序暂不可读。",
        ScreenReason::EventHookUnavailable => "无法订阅 Windows 窗口事件。",
        ScreenReason::WorkerUnavailable => "暂时无法生成屏幕摘要。",
        ScreenReason::LedgerUnavailable => "暂时无法保存屏幕记录。",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confirmation::ActionKind;
    use crate::confirmation::card::CardStatus;
    use crate::confirmation::card::feed::{ReviewItemId, ReviewRemainingBucket};
    use crate::daily_focus::{DailyFocusCountBucket, DailyFocusCountsInput};
    use crate::resident_status::{LastEpisodeKind, PendingProposalBucket};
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
    fn screen_section_distinguishes_disabled_waiting_unavailable_and_stale() {
        use cyberspine_sensing::screen::{ControlKind, ScreenSummary};

        let now = Instant::now();
        let mut summary = ScreenSummary::start(Some("sample.exe"), "Sample window".chars());
        summary.add_control(ControlKind::Text);
        summary.add_fragment(ControlKind::Text, "Visible label".chars());
        let input = |screen| {
            StatusWindowSource::received(
                StatusWindowInput {
                    screen: Some(screen),
                    ..Default::default()
                },
                now,
            )
        };
        assert_eq!(
            input(ScreenStatus::Disabled).screen_lines(now),
            ["屏幕摘要未启用。"]
        );
        assert!(input(ScreenStatus::Waiting).screen_lines(now)[0].contains("暂无"));
        assert!(
            input(ScreenStatus::Unavailable {
                reason: ScreenReason::WindowUnreadable
            })
            .screen_lines(now)[0]
                .contains("暂不可读")
        );
        let observed = input(ScreenStatus::Observed { at_ms: 1, summary });
        assert_eq!(
            observed.screen_lines(now),
            ["sample.exe · Sample window", "文本", "Visible label"]
        );
        assert_eq!(
            observed.screen_lines(now + STATUS_FRESHNESS_WINDOW),
            ["暂时无法读取屏幕摘要。"]
        );
    }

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
                assert_eq!(expired.text, "近七日计数已过期，未收到新回复。");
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
            "记录 · 上次状态已过期"
        );
        assert_eq!(
            source.resident(now, FluentTheme::Light).lines[4],
            "情况说明 · 已过期"
        );
        assert_eq!(
            source.resident(deadline, FluentTheme::Light).lines[4],
            "情况说明 · 上次状态已过期"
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
        assert_eq!(old_counts.text, "今天计数已过期，未收到新回复。");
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
            "连接状态 · 已连接（运行状态暂不可用）"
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
            "连接状态 · 已连接（运行中）"
        );
        assert_eq!(
            unavailable.resident(deadline, FluentTheme::Light).lines[0],
            "后台暂不可用 · 未收到新回复，上次状态已过期"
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
                "连接状态 · 已连接（运行状态暂不可用）",
                "待确认建议 · 暂不可用",
                "最近活动 · 暂不可用",
                "记录 · 暂时读不到状态",
                "情况说明 · 状态暂不可用",
            ]
        );
        let expired = now + STATUS_FRESHNESS_WINDOW;
        assert_eq!(source.daily_focus(expired), DailyFocusView::Stale(focus));
        assert_eq!(
            source.resident(expired, FluentTheme::Light).lines[0],
            "后台暂不可用 · 未收到新回复，上次状态已过期"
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
                "情况说明 · 上次状态已过期"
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
                "情况说明 · 已过期"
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
    fn successful_probe_keeps_missing_providers_distinct_from_missing_connection() {
        let now = Instant::now();
        let source = StatusWindowSource::received(
            StatusWindowInput {
                probe_confirmed: true,
                ..Default::default()
            },
            now,
        );
        assert_eq!(
            StatusWindowSource::default().connection(now),
            ConnectionStatus::Unavailable
        );
        assert_eq!(source.connection(now), ConnectionStatus::Connected);
        let card = source.resident(now, FluentTheme::Light);
        assert_eq!(card.lines[0], "连接状态 · 已连接（运行状态暂不可用）");
        assert_eq!(card.daily_counts_line.kind, FocusCountsKind::Unknown);
        assert_eq!(source.daily_focus(now), DailyFocusView::Unavailable);
        assert_eq!(source.reviews(now).status(), CardStatus::Unavailable);
        assert_eq!(
            source.connection(now + STATUS_FRESHNESS_WINDOW),
            ConnectionStatus::Stale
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

    #[test]
    fn a_partial_poll_preserves_connection_and_a_total_loss_expires_previous_sections() {
        let now = Instant::now();
        let mut history = StatusHistory::default();
        let live = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(ResidentStatusInput {
                    perception_freshness: PerceptionFreshness::Recent,
                    draft_absence_reason: DraftAbsenceReason::NoDraft,
                    daily_counts: DailyFocusCountsInput::NoData,
                    weekly_counts: WeeklyFocusCountsInput::NoData,
                    ..STATUS
                }),
                situation: Some(SituationStatus::QuietContextClear),
                reviews: Some(Vec::new()),
                ..Default::default()
            },
            now,
        )
        .with_history(&mut history);
        let card = live.resident(now, FluentTheme::Light);
        assert_eq!(card.lines[3], "记录 · 最近有更新");
        assert_eq!(card.lines[4], "情况说明 · 暂无");
        assert_eq!(card.daily_counts_line.kind, FocusCountsKind::NoData);

        let partial = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(STATUS),
                daily_focus: Some(DailyFocusInput::NoData),
                ..Default::default()
            },
            now,
        )
        .with_history(&mut history);
        assert_eq!(partial.connection(now), ConnectionStatus::Connected);
        assert_eq!(partial.reviews(now).status(), CardStatus::Unavailable);
        assert_eq!(
            partial
                .resident(now, FluentTheme::Light)
                .daily_counts_line
                .kind,
            FocusCountsKind::Unknown
        );
        let expired = partial.resident(now + STATUS_FRESHNESS_WINDOW, FluentTheme::Light);
        assert_eq!(expired.lines[3], "记录 · 上次状态已过期");
        assert_eq!(expired.lines[4], "情况说明 · 上次状态已过期");

        let lost = StatusWindowSource::received(StatusWindowInput::default(), now)
            .with_history(&mut history);
        assert_eq!(lost.fresh_until(now), None);
        assert_eq!(lost.connection(now), ConnectionStatus::Stale);
        assert_eq!(
            lost.resident(now, FluentTheme::Light)
                .daily_counts_line
                .kind,
            FocusCountsKind::Stale
        );
        assert_eq!(
            lost.resident(now, FluentTheme::Light)
                .weekly_counts_line
                .kind,
            FocusCountsKind::Stale
        );
        assert_eq!(lost.reviews(now).status(), CardStatus::Stale);
        assert_eq!(lost.situation(now), SituationView::Stale);
        assert_eq!(
            lost.daily_focus(now),
            DailyFocusView::Stale(DailyFocusInput::NoData)
        );

        let recovered = StatusWindowSource::received(
            StatusWindowInput {
                reviews: Some(Vec::new()),
                ..Default::default()
            },
            now,
        )
        .with_history(&mut history);
        assert_eq!(recovered.connection(now), ConnectionStatus::Connected);
        assert_eq!(recovered.reviews(now).status(), CardStatus::NoPending);
        assert_eq!(
            recovered
                .resident(now, FluentTheme::Light)
                .daily_counts_line
                .kind,
            FocusCountsKind::Unknown
        );
    }

    #[test]
    fn review_buttons_follow_the_current_feed_and_reported_cooldown() {
        let now = Instant::now();
        let interaction = ReviewInteraction::default();
        let source = StatusWindowSource::received(
            StatusWindowInput {
                reviews: Some(Vec::new()),
                situation: Some(SituationStatus::WatchDismissalCooldown),
                ..Default::default()
            },
            now,
        );
        let unavailable = StatusWindowSource::default();
        let live_without_feed = StatusWindowSource::received(
            StatusWindowInput {
                probe_confirmed: true,
                ..Default::default()
            },
            now,
        );
        for (source, observed_at, reason) in [
            (&source, now, "暂无待确认动作。短时间内不会再提醒。"),
            (
                &source,
                now + STATUS_FRESHNESS_WINDOW,
                "后台暂不可用，待确认列表已过期，暂时无法忽略。",
            ),
            (&unavailable, now, "后台暂不可用，无法忽略待确认动作。"),
            (&live_without_feed, now, "已连接，暂时无法读取待确认列表。"),
        ] {
            let feed = interaction.feed(source, observed_at);
            assert!(feed.cards().is_empty());
            assert_eq!(
                interaction.empty_feed_reason(feed.status(), source, observed_at),
                reason
            );
        }

        let paused = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(ResidentStatusInput {
                    state: ResidentState::Paused,
                    ..STATUS
                }),
                reviews: Some(vec![ReviewFeedItem {
                    id: ReviewItemId(12),
                    kind: Some(ActionKind::OpenWorkspace),
                    remaining: ReviewRemainingBucket::OneMinuteOrLess,
                    approve_enabled: false,
                }]),
                ..Default::default()
            },
            now,
        );
        let feed = interaction.feed(&paused, now);
        let card = &feed.cards()[0];
        assert_eq!(
            interaction.card_disabled_reason(card, &paused, now),
            Some("后台程序已暂停，暂时无法忽略。")
        );
        assert!(!interaction.can_submit(card.dismissal().unwrap(), &paused, now));
    }

    #[test]
    fn only_an_acknowledgment_retires_the_exact_review_even_if_the_feed_still_lists_it() {
        use crate::shell::DismissalStatus;

        let now = Instant::now();
        let item = ReviewFeedItem {
            id: ReviewItemId(12),
            kind: Some(ActionKind::OpenWorkspace),
            remaining: ReviewRemainingBucket::OneMinuteOrLess,
            approve_enabled: false,
        };
        let next = ReviewFeedItem {
            id: ReviewItemId(13),
            ..item
        };
        let source = StatusWindowSource::received(
            StatusWindowInput {
                reviews: Some(vec![item, next]),
                ..Default::default()
            },
            now,
        );
        let mut interaction = ReviewInteraction::default();
        let feed = interaction.feed(&source, now);
        let first = &feed.cards()[0];
        let dismissal = first.dismissal().unwrap();
        let other = feed.cards()[1].dismissal().unwrap();
        assert_eq!(interaction.card_disabled_reason(first, &source, now), None);

        for result in [
            DismissalStatus::NotDelivered,
            DismissalStatus::Denied,
            DismissalStatus::Unavailable,
            DismissalStatus::Acknowledged,
        ] {
            interaction.submitted(dismissal, true);
            assert!(!interaction.can_submit(dismissal, &source, now));
            assert!(!interaction.can_submit(other, &source, now));
            interaction.refreshed(Some(result));
            assert!(interaction.can_submit(other, &source, now));
            if result == DismissalStatus::Unavailable {
                assert!(!interaction.can_submit(dismissal, &source, now));
                assert_eq!(
                    interaction.card_disabled_reason(first, &source, now),
                    Some("后台程序暂无法处理忽略，请等待刷新。")
                );
                interaction.refreshed(None);
            }
            let current = interaction.feed(&source, now);
            if result == DismissalStatus::Acknowledged {
                assert_eq!(current.cards().len(), 1);
                assert_eq!(current.cards()[0].dismissal(), Some(other));
                assert!(!interaction.can_submit(dismissal, &source, now));
                assert_eq!(
                    interaction.feedback(),
                    Some("上次忽略已确认，短时间内不会再提醒。")
                );
            } else {
                assert_eq!(current.cards().len(), 2);
                assert!(interaction.can_submit(dismissal, &source, now));
            }
        }
        interaction.submitted(other, true);
        interaction.refreshed(Some(DismissalStatus::Acknowledged));
        let dismissed = interaction.feed(&source, now);
        assert_eq!(dismissed.status(), CardStatus::Dismissed);
        assert!(dismissed.cards().is_empty());
        assert!(!interaction.can_submit(dismissal, &source, now));
        assert!(!interaction.can_submit(other, &source, now));
    }

    #[test]
    fn approval_requires_the_fresh_enabled_card_and_continuous_window_focus() {
        let start = Instant::now();
        let id = ReviewItemId(17);
        let make_source = |approve_enabled| {
            StatusWindowSource::received(
                StatusWindowInput {
                    reviews: Some(vec![ReviewFeedItem {
                        id,
                        kind: Some(ActionKind::OpenWorkspace),
                        remaining: ReviewRemainingBucket::OneMinuteOrLess,
                        approve_enabled,
                    }]),
                    ..Default::default()
                },
                start,
            )
        };
        let source = make_source(true);
        let mut interaction = ReviewInteraction::default();
        let age = crate::confirmation::MIN_FOCUSED_AGE;
        assert_eq!(
            interaction.track_approval_focus(&source, true, start),
            Some(start + age)
        );
        assert!(!interaction.can_approve(id, &source, true, start));
        assert!(interaction.can_approve(id, &source, true, start + age));
        assert!(!interaction.can_approve(id, &make_source(false), true, start + age));
        assert!(!interaction.can_approve(ReviewItemId(18), &source, true, start + age));
        assert!(!interaction.can_approve(id, &source, true, start + STATUS_FRESHNESS_WINDOW));
        interaction.track_approval_focus(&source, false, start + age);
        interaction.track_approval_focus(&source, true, start + age);
        assert!(!interaction.can_approve(id, &source, true, start + age));
        assert!(interaction.can_approve(id, &source, true, start + 2 * age));
        interaction.approval_submitted(true);
        assert!(!interaction.can_approve(id, &source, true, start + 2 * age));
    }

    #[test]
    fn dismissal_requires_the_selected_item_in_a_fresh_feed() {
        let received_at = Instant::now();
        let item = ReviewFeedItem {
            id: ReviewItemId(8),
            kind: Some(ActionKind::OpenWorkspace),
            remaining: ReviewRemainingBucket::OneMinuteOrLess,
            approve_enabled: false,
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
