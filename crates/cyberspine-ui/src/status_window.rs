//! The GPUI host's status cards in display order.

use crate::confirmation::card::{CardInput, ConfirmationCard};
use crate::fluent_tokens::FluentTheme;
use crate::resident_status::{PendingProposalBucket, ResidentStatusCard, ResidentStatusInput};

pub enum StatusWindowCard {
    Resident(ResidentStatusCard),
    Confirmation(ConfirmationCard<'static>),
}

impl StatusWindowCard {
    pub fn startup(theme: FluentTheme) -> [Self; 2] {
        Self::project(None, theme)
    }

    /// Both cards reflect the same resident snapshot. Missing data remains unavailable.
    pub fn project(status: Option<ResidentStatusInput>, theme: FluentTheme) -> [Self; 2] {
        let confirmation = match status.map(|status| status.pending_proposals) {
            None => CardInput::Unavailable,
            Some(PendingProposalBucket::Zero) => CardInput::NoPending,
            Some(PendingProposalBucket::One | PendingProposalBucket::TwoOrMore) => {
                CardInput::PendingSummary
            }
        };
        [
            Self::Resident(ResidentStatusCard::project(status, theme)),
            Self::Confirmation(ConfirmationCard::project(confirmation)),
        ]
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::Resident(card) => card.title,
            Self::Confirmation(_) => "待确认动作",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confirmation::card::{Affordances, CardStatus};
    use crate::resident_status::{LastEpisodeKind, ResidentState};

    #[test]
    fn startup_shows_disconnected_resident_and_unavailable_confirmation() {
        for theme in [FluentTheme::Light, FluentTheme::Dark] {
            let cards = StatusWindowCard::startup(theme);
            assert_eq!(
                cards.each_ref().map(StatusWindowCard::title),
                ["常驻服务状态", "待确认动作"]
            );

            let [
                StatusWindowCard::Resident(resident),
                StatusWindowCard::Confirmation(confirmation),
            ] = cards
            else {
                panic!("expected resident and confirmation cards in display order");
            };
            assert_eq!(
                resident.lines,
                [
                    "连接状态 · 未连接",
                    "待审核请求 · 暂无数据",
                    "最近活动 · 暂无数据"
                ]
            );
            assert_eq!(confirmation.status, CardStatus::Unavailable);
            assert_eq!(confirmation.status.label_zh_cn(), "待确认动作状态不可用");
            assert_eq!(confirmation.affordances, Affordances::default());
        }
    }

    #[test]
    fn reported_buckets_drive_both_cards_without_review_affordances() {
        for (bucket, resident_label, confirmation_status, confirmation_label) in [
            (
                PendingProposalBucket::Zero,
                "待审核请求 · 无",
                CardStatus::NoPending,
                "暂无待确认动作",
            ),
            (
                PendingProposalBucket::One,
                "待审核请求 · 1 项",
                CardStatus::Pending,
                "等待确认",
            ),
            (
                PendingProposalBucket::TwoOrMore,
                "待审核请求 · 2 项或以上",
                CardStatus::Pending,
                "等待确认",
            ),
        ] {
            let status = ResidentStatusInput {
                state: ResidentState::Running,
                pending_proposals: bucket,
                last_episode: LastEpisodeKind::None,
            };
            let [
                StatusWindowCard::Resident(resident),
                StatusWindowCard::Confirmation(confirmation),
            ] = StatusWindowCard::project(Some(status), FluentTheme::Light)
            else {
                panic!("expected resident and confirmation cards in display order");
            };
            assert_eq!(
                resident.lines,
                ["运行状态 · 运行中", resident_label, "最近活动 · 无记录"]
            );
            assert_eq!(confirmation.status, confirmation_status);
            assert_eq!(confirmation.status.label_zh_cn(), confirmation_label);
            assert_eq!(confirmation.kind, None);
            assert_eq!(confirmation.target_label(), None);
            assert_eq!(confirmation.expiry, None);
            assert_eq!(confirmation.affordances, Affordances::default());
        }
    }
}
