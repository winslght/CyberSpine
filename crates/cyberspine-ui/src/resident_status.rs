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
    /// Resident state, requests awaiting review, and latest activity, in display order.
    pub lines: [&'static str; 3],
    pub colors: ResidentStatusColors,
}

impl ResidentStatusCard {
    /// An absent snapshot displays unavailable status, reviews, and activity.
    pub fn project(input: Option<ResidentStatusInput>, theme: FluentTheme) -> Self {
        let lines = match input {
            None => [
                "Status · Unavailable",
                "Awaiting review · Unknown",
                "Latest activity · Unavailable",
            ],
            Some(input) => [
                match input.state {
                    ResidentState::Running => "Status · Running",
                    ResidentState::Paused => "Status · Paused",
                },
                match input.pending_proposals {
                    PendingProposalBucket::Zero => "Awaiting review · No requests",
                    PendingProposalBucket::One => "Awaiting review · 1 request",
                    PendingProposalBucket::TwoOrMore => "Awaiting review · 2 or more requests",
                },
                match input.last_episode {
                    LastEpisodeKind::Fact => "Latest activity · Observation recorded",
                    LastEpisodeKind::Hypothesis => "Latest activity · Possible explanation noted",
                    LastEpisodeKind::Proposal => "Latest activity · Action proposed",
                    LastEpisodeKind::Approval => "Latest activity · Review decision recorded",
                    LastEpisodeKind::ActionResult => "Latest activity · Action result recorded",
                    LastEpisodeKind::None => "Latest activity · No activity recorded",
                },
            ],
        };
        let palette = FluentTokens::for_theme(theme).colors;
        Self {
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
    fn unavailable_snapshot_is_distinct_from_reported_empty_status() {
        assert_eq!(
            ResidentStatusCard::project(None, FluentTheme::Light).lines,
            [
                "Status · Unavailable",
                "Awaiting review · Unknown",
                "Latest activity · Unavailable",
            ]
        );
        assert_eq!(
            ResidentStatusCard::project(Some(EMPTY), FluentTheme::Light).lines,
            [
                "Status · Running",
                "Awaiting review · No requests",
                "Latest activity · No activity recorded",
            ]
        );
    }

    #[test]
    fn paused_status_reports_each_pending_bucket() {
        for (pending_proposals, expected) in [
            (PendingProposalBucket::Zero, "Awaiting review · No requests"),
            (PendingProposalBucket::One, "Awaiting review · 1 request"),
            (
                PendingProposalBucket::TwoOrMore,
                "Awaiting review · 2 or more requests",
            ),
        ] {
            let input = ResidentStatusInput {
                state: ResidentState::Paused,
                pending_proposals,
                ..EMPTY
            };
            let [state, pending, latest] =
                ResidentStatusCard::project(Some(input), FluentTheme::Light).lines;
            assert_eq!(state, "Status · Paused");
            assert_eq!(pending, expected);
            assert_eq!(latest, "Latest activity · No activity recorded");
        }
    }

    #[test]
    fn latest_activity_reports_each_kind() {
        for (last_episode, expected) in [
            (
                LastEpisodeKind::Fact,
                "Latest activity · Observation recorded",
            ),
            (
                LastEpisodeKind::Hypothesis,
                "Latest activity · Possible explanation noted",
            ),
            (
                LastEpisodeKind::Proposal,
                "Latest activity · Action proposed",
            ),
            (
                LastEpisodeKind::Approval,
                "Latest activity · Review decision recorded",
            ),
            (
                LastEpisodeKind::ActionResult,
                "Latest activity · Action result recorded",
            ),
            (
                LastEpisodeKind::None,
                "Latest activity · No activity recorded",
            ),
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
