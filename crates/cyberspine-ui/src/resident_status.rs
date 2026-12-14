//! Portable view model for the first window's resident status card.

use crate::daily_focus::{DailyFocusCountsInput, DailyFocusCountsLine, daily_focus_counts_line};
use crate::fluent_tokens::{FluentTheme, FluentTokens, Rgba};
use crate::weekly_focus::{FocusCountsLine, WeeklyFocusCountsInput, weekly_focus_counts_line};

/// Whether the window has a recent authenticated response from the resident.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connected,
    Unavailable,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResidentState {
    Running,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingProposalBucket {
    Zero,
    One,
    TwoOrMore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LastEpisodeKind {
    Fact,
    Hypothesis,
    Proposal,
    Approval,
    ActionResult,
    /// The resident reports no recorded episode.
    None,
}

/// How recently the resident observed a perception tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PerceptionFreshness {
    #[default]
    Unknown,
    Recent,
    Stale,
}

/// The resident's coarse report on draft availability.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DraftAbsenceReason {
    #[default]
    Unknown,
    Present,
    NoDraft,
    Expired,
    Unreadable,
}

/// The coarse status reported by the resident.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidentStatusInput {
    pub state: ResidentState,
    pub pending_proposals: PendingProposalBucket,
    pub last_episode: LastEpisodeKind,
    pub perception_freshness: PerceptionFreshness,
    pub draft_absence_reason: DraftAbsenceReason,
    pub daily_counts: DailyFocusCountsInput,
    pub weekly_counts: WeeklyFocusCountsInput,
}

/// Tracks which sections contributed evidence without retaining old counts or state.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ResidentStatusEvidence {
    status: bool,
    perception: bool,
    draft: bool,
    daily_counts: bool,
    weekly_counts: bool,
}

impl ResidentStatusEvidence {
    pub(crate) fn record(&mut self, input: Option<ResidentStatusInput>, has_draft_summary: bool) {
        self.draft |= has_draft_summary;
        if let Some(input) = input {
            self.status = true;
            self.perception |= input.perception_freshness != PerceptionFreshness::Unknown;
            self.draft |= matches!(
                input.draft_absence_reason,
                DraftAbsenceReason::Present
                    | DraftAbsenceReason::NoDraft
                    | DraftAbsenceReason::Expired
            );
            self.daily_counts |= input.daily_counts != DailyFocusCountsInput::Unknown;
            self.weekly_counts |= input.weekly_counts != WeeklyFocusCountsInput::Unknown;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidentStatusColors {
    /// Card fill, composited over the window surface.
    pub surface: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResidentStatusCard {
    pub title: &'static str,
    /// Resident state, requests awaiting review, latest activity, perception freshness, and draft availability.
    pub lines: [&'static str; 5],
    pub daily_counts_line: DailyFocusCountsLine,
    pub weekly_counts_line: FocusCountsLine,
    pub colors: ResidentStatusColors,
}

impl ResidentStatusCard {
    /// An absent snapshot displays disconnected status and unavailable details.
    pub fn project(input: Option<ResidentStatusInput>, theme: FluentTheme) -> Self {
        let connection = if input.is_some() {
            ConnectionStatus::Connected
        } else {
            ConnectionStatus::Unavailable
        };
        Self::project_with_connection(
            input,
            connection,
            false,
            ResidentStatusEvidence::default(),
            theme,
        )
    }

    pub(crate) fn project_with_connection(
        input: Option<ResidentStatusInput>,
        connection: ConnectionStatus,
        has_draft_summary: bool,
        evidence: ResidentStatusEvidence,
        theme: FluentTheme,
    ) -> Self {
        let stale = connection == ConnectionStatus::Stale;
        let lines = match (connection, input) {
            (ConnectionStatus::Unavailable, _) => [
                "常驻不可用 · 未收到回复，请确认常驻服务已启动",
                "待审核请求 · 未连接，无法读取",
                "最近活动 · 未连接，无法读取",
                "感知 · 未连接，无法读取",
                "草案 · 未连接，无法读取",
            ],
            (ConnectionStatus::Stale, _) => [
                "常驻不可用 · 未收到新回复，上次状态已过期",
                if evidence.status {
                    "待审核请求 · 上次计数已过期"
                } else {
                    "待审核请求 · 无法读取"
                },
                if evidence.status {
                    "最近活动 · 上次状态已过期"
                } else {
                    "最近活动 · 无法读取"
                },
                if evidence.perception {
                    "感知 · 上次心跳状态已过期"
                } else {
                    "感知 · 无法读取心跳状态"
                },
                if evidence.draft {
                    "草案 · 上次状态已过期"
                } else {
                    "草案 · 无法读取状态"
                },
            ],
            (ConnectionStatus::Connected, None) => [
                "连接状态 · 已连接（运行状态暂不可用）",
                "待审核请求 · 暂不可用",
                "最近活动 · 暂不可用",
                "感知 · 心跳状态暂不可用",
                draft_line(DraftAbsenceReason::Unknown, has_draft_summary),
            ],
            (ConnectionStatus::Connected, Some(input)) => [
                match input.state {
                    ResidentState::Running => "连接状态 · 已连接（运行中）",
                    ResidentState::Paused => "连接状态 · 已连接（已暂停）",
                },
                match input.pending_proposals {
                    PendingProposalBucket::Zero => "待审核请求 · 无",
                    PendingProposalBucket::One => "待审核请求 · 1 项",
                    PendingProposalBucket::TwoOrMore => "待审核请求 · 2 项或以上",
                },
                match input.last_episode {
                    LastEpisodeKind::Fact => "最近活动 · 已记录观察结果",
                    LastEpisodeKind::Hypothesis => "最近活动 · 已记录假设",
                    LastEpisodeKind::Proposal => "最近活动 · 已提出操作建议",
                    LastEpisodeKind::Approval => "最近活动 · 已记录审核决定",
                    LastEpisodeKind::ActionResult => "最近活动 · 已记录操作结果",
                    LastEpisodeKind::None => "最近活动 · 无记录",
                },
                match input.perception_freshness {
                    PerceptionFreshness::Unknown => "感知 · 心跳状态暂不可用",
                    PerceptionFreshness::Recent => "感知 · 最近有更新",
                    PerceptionFreshness::Stale => "感知 · 心跳已过期，已有一段时间未更新",
                },
                draft_line(input.draft_absence_reason, has_draft_summary),
            ],
        };
        let mut daily_counts_line =
            daily_focus_counts_line(input.map(|status| status.daily_counts).unwrap_or_default());
        let mut weekly_counts_line =
            weekly_focus_counts_line(input.map_or(WeeklyFocusCountsInput::Unknown, |status| {
                status.weekly_counts
            }));
        if stale && evidence.daily_counts {
            daily_counts_line = FocusCountsLine::stale("今天计数已过期，未收到新回复。");
        }
        if stale && evidence.weekly_counts {
            weekly_counts_line = FocusCountsLine::stale("近七日计数已过期，未收到新回复。");
        }
        let palette = FluentTokens::for_theme(theme).colors;
        Self {
            title: "常驻服务状态",
            lines,
            daily_counts_line,
            weekly_counts_line,
            colors: ResidentStatusColors {
                surface: palette.card,
                text: palette.text_primary,
                muted: palette.text_secondary,
                accent: palette.accent,
            },
        }
    }
}

fn draft_line(reason: DraftAbsenceReason, has_summary: bool) -> &'static str {
    match reason {
        DraftAbsenceReason::NoDraft => "草案 · 暂无草案",
        DraftAbsenceReason::Expired => "草案 · 常驻服务报告草案已过期",
        _ if has_summary => "草案 · 有草案",
        DraftAbsenceReason::Present => "草案 · 有草案，摘要暂不可用",
        DraftAbsenceReason::Unreadable => "草案 · 暂时读不到",
        DraftAbsenceReason::Unknown => "草案 · 状态暂不可用",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daily_focus::{DailyFocusCountBucket, DailyFocusCountsKind};

    const EMPTY: ResidentStatusInput = ResidentStatusInput {
        state: ResidentState::Running,
        pending_proposals: PendingProposalBucket::Zero,
        last_episode: LastEpisodeKind::None,
        perception_freshness: PerceptionFreshness::Unknown,
        draft_absence_reason: DraftAbsenceReason::Unknown,
        daily_counts: DailyFocusCountsInput::Unknown,
        weekly_counts: WeeklyFocusCountsInput::Unknown,
    };

    #[test]
    fn default_card_reports_only_disconnected_and_unavailable_values() {
        for theme in [FluentTheme::Light, FluentTheme::Dark] {
            let card = ResidentStatusCard::project(None, theme);
            assert_eq!(card.title, "常驻服务状态");
            assert_eq!(
                card.lines,
                [
                    "常驻不可用 · 未收到回复，请确认常驻服务已启动",
                    "待审核请求 · 未连接，无法读取",
                    "最近活动 · 未连接，无法读取",
                    "感知 · 未连接，无法读取",
                    "草案 · 未连接，无法读取",
                ]
            );
            assert_eq!(card.daily_counts_line.kind, DailyFocusCountsKind::Unknown);
            assert_eq!(card.daily_counts_line.text, "暂时无法读取今天的计数。");
        }
    }

    #[test]
    fn reported_empty_status_displays_observed_values() {
        assert_eq!(
            ResidentStatusCard::project(Some(EMPTY), FluentTheme::Light).lines,
            [
                "连接状态 · 已连接（运行中）",
                "待审核请求 · 无",
                "最近活动 · 无记录",
                "感知 · 心跳状态暂不可用",
                "草案 · 状态暂不可用",
            ]
        );
    }

    #[test]
    fn paused_status_reports_each_pending_bucket() {
        for (pending_proposals, expected) in [
            (PendingProposalBucket::Zero, "待审核请求 · 无"),
            (PendingProposalBucket::One, "待审核请求 · 1 项"),
            (PendingProposalBucket::TwoOrMore, "待审核请求 · 2 项或以上"),
        ] {
            let input = ResidentStatusInput {
                state: ResidentState::Paused,
                pending_proposals,
                ..EMPTY
            };
            let [state, pending, latest, ..] =
                ResidentStatusCard::project(Some(input), FluentTheme::Light).lines;
            assert_eq!(state, "连接状态 · 已连接（已暂停）");
            assert_eq!(pending, expected);
            assert_eq!(latest, "最近活动 · 无记录");
        }
    }

    #[test]
    fn latest_activity_reports_each_kind() {
        for (last_episode, expected) in [
            (LastEpisodeKind::Fact, "最近活动 · 已记录观察结果"),
            (LastEpisodeKind::Hypothesis, "最近活动 · 已记录假设"),
            (LastEpisodeKind::Proposal, "最近活动 · 已提出操作建议"),
            (LastEpisodeKind::Approval, "最近活动 · 已记录审核决定"),
            (LastEpisodeKind::ActionResult, "最近活动 · 已记录操作结果"),
            (LastEpisodeKind::None, "最近活动 · 无记录"),
        ] {
            let input = ResidentStatusInput {
                last_episode,
                ..EMPTY
            };
            let card = ResidentStatusCard::project(Some(input), FluentTheme::Light);
            assert_eq!(card.lines[2], expected);
        }
    }

    #[test]
    fn perception_line_uses_the_reported_bucket() {
        for (perception_freshness, expected) in [
            (PerceptionFreshness::Recent, "感知 · 最近有更新"),
            (
                PerceptionFreshness::Stale,
                "感知 · 心跳已过期，已有一段时间未更新",
            ),
        ] {
            let input = ResidentStatusInput {
                perception_freshness,
                ..EMPTY
            };
            assert_eq!(
                ResidentStatusCard::project(Some(input), FluentTheme::Light).lines[3],
                expected
            );
        }
    }

    #[test]
    fn draft_line_uses_the_reported_bucket() {
        for (draft_absence_reason, expected) in [
            (DraftAbsenceReason::Present, "草案 · 有草案，摘要暂不可用"),
            (DraftAbsenceReason::NoDraft, "草案 · 暂无草案"),
            (DraftAbsenceReason::Expired, "草案 · 常驻服务报告草案已过期"),
            (DraftAbsenceReason::Unreadable, "草案 · 暂时读不到"),
        ] {
            let input = ResidentStatusInput {
                draft_absence_reason,
                ..EMPTY
            };
            assert_eq!(
                ResidentStatusCard::project(Some(input), FluentTheme::Light).lines[4],
                expected
            );
        }
    }

    #[test]
    fn daily_counts_distinguish_unknown_no_data_and_recorded_zeros() {
        let zero = DailyFocusCountBucket::from_capped_count(0).unwrap();
        for (daily_counts, kind, text) in [
            (
                DailyFocusCountsInput::default(),
                DailyFocusCountsKind::Unknown,
                "暂时无法读取今天的计数。",
            ),
            (
                DailyFocusCountsInput::NoData,
                DailyFocusCountsKind::NoData,
                "今天暂无记录。",
            ),
            (
                DailyFocusCountsInput::Recorded {
                    sensed: zero,
                    quiet: zero,
                    escalated: zero,
                },
                DailyFocusCountsKind::Recorded,
                "今天记录到感知0轮、安静0次、升级0次。",
            ),
        ] {
            let input = ResidentStatusInput {
                daily_counts,
                ..EMPTY
            };
            let line =
                ResidentStatusCard::project(Some(input), FluentTheme::Light).daily_counts_line;
            assert_eq!(line.kind, kind);
            assert_eq!(line.text, text);
        }
    }

    #[test]
    fn both_themes_use_fluent_card_roles() {
        for theme in [FluentTheme::Light, FluentTheme::Dark] {
            let palette = FluentTokens::for_theme(theme).colors;
            for input in [None, Some(EMPTY)] {
                let card = ResidentStatusCard::project(input, theme);
                assert_eq!(card.colors.surface, palette.card);
                assert_eq!(card.colors.text, palette.text_primary);
                assert_eq!(card.colors.muted, palette.text_secondary);
                assert_eq!(card.colors.accent, palette.accent);
            }
        }
    }
}
