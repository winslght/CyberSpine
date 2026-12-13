//! Portable view model for the first window's resident status card.

use crate::fluent_tokens::{FluentTheme, FluentTokens, Rgba};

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

/// The coarse status reported by the resident.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidentStatusInput {
    pub state: ResidentState,
    pub pending_proposals: PendingProposalBucket,
    pub last_episode: LastEpisodeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidentStatusColors {
    /// Card fill, composited over the window surface.
    pub surface: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidentStatusCard {
    pub title: &'static str,
    /// Resident state, requests awaiting review, and latest activity, in display order.
    pub lines: [&'static str; 3],
    pub colors: ResidentStatusColors,
}

impl ResidentStatusCard {
    /// An absent snapshot displays unavailable status, reviews, and activity.
    pub fn project(input: Option<ResidentStatusInput>, theme: FluentTheme) -> Self {
        let lines = match input {
            None => [
                "连接状态 · 未连接",
                "待审核请求 · 暂无数据",
                "最近活动 · 暂无数据",
            ],
            Some(input) => [
                match input.state {
                    ResidentState::Running => "运行状态 · 运行中",
                    ResidentState::Paused => "运行状态 · 已暂停",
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
            ],
        };
        let palette = FluentTokens::for_theme(theme).colors;
        Self {
            title: "常驻服务状态",
            lines,
            colors: ResidentStatusColors {
                surface: palette.card,
                text: palette.text_primary,
                muted: palette.text_secondary,
                accent: palette.accent,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: ResidentStatusInput = ResidentStatusInput {
        state: ResidentState::Running,
        pending_proposals: PendingProposalBucket::Zero,
        last_episode: LastEpisodeKind::None,
    };

    #[test]
    fn default_card_reports_only_disconnected_and_unavailable_values() {
        for theme in [FluentTheme::Light, FluentTheme::Dark] {
            let card = ResidentStatusCard::project(None, theme);
            assert_eq!(card.title, "常驻服务状态");
            assert_eq!(
                card.lines,
                [
                    "连接状态 · 未连接",
                    "待审核请求 · 暂无数据",
                    "最近活动 · 暂无数据",
                ]
            );
        }
    }

    #[test]
    fn reported_empty_status_displays_observed_values() {
        assert_eq!(
            ResidentStatusCard::project(Some(EMPTY), FluentTheme::Light).lines,
            ["运行状态 · 运行中", "待审核请求 · 无", "最近活动 · 无记录"]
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
            let [state, pending, latest] =
                ResidentStatusCard::project(Some(input), FluentTheme::Light).lines;
            assert_eq!(state, "运行状态 · 已暂停");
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
