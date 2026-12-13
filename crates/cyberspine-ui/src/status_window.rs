//! The GPUI host's status cards in display order.

use cyberspine_core::review::WorkspaceReview;
use std::time::{Duration, Instant};

use crate::confirmation::card::{CardInput, ConfirmationCard};
use crate::fluent_tokens::FluentTheme;
use crate::resident_status::{PendingProposalBucket, ResidentStatusCard, ResidentStatusInput};

/// Allow brief gaps between updates while bounding how long a snapshot is current.
const STATUS_FRESHNESS_WINDOW: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusWindowInput {
    pub status: ResidentStatusInput,
    /// An exact review from the trusted resident, when the host has one.
    pub review: Option<WorkspaceReview>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusWindowSource {
    #[default]
    Disconnected,
    Snapshot {
        input: StatusWindowInput,
        /// Monotonic time when this snapshot was received from the resident.
        received_at: Instant,
    },
}

impl StatusWindowSource {
    /// When the currently fresh snapshot will expire, for scheduling a redraw.
    pub fn fresh_until(self, now: Instant) -> Option<Instant> {
        let Self::Snapshot { received_at, .. } = self else {
            return None;
        };
        let expires_at = received_at.checked_add(STATUS_FRESHNESS_WINDOW)?;
        (received_at <= now && now < expires_at).then_some(expires_at)
    }
}

pub enum StatusWindowCard {
    Resident(ResidentStatusCard),
    Confirmation(ConfirmationCard<'static>),
}

impl StatusWindowCard {
    /// Both cards use the same freshness check, including at the expiry boundary.
    pub fn project(source: StatusWindowSource, now: Instant, theme: FluentTheme) -> [Self; 2] {
        let status = match source {
            StatusWindowSource::Snapshot { input, .. } if source.fresh_until(now).is_some() => {
                Some(input.status)
            }
            _ => None,
        };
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
        let now = Instant::now();
        for theme in [FluentTheme::Light, FluentTheme::Dark] {
            let cards = StatusWindowCard::project(StatusWindowSource::default(), now, theme);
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
        let received_at = Instant::now();
        let now = received_at + Duration::from_secs(29);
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
            ] = StatusWindowCard::project(
                StatusWindowSource::Snapshot {
                    input: StatusWindowInput {
                        status,
                        review: None,
                    },
                    received_at,
                },
                now,
                FluentTheme::Light,
            )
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

    #[test]
    fn expired_snapshots_hide_all_reported_values() {
        let received_at = Instant::now();
        let expires_at = received_at + Duration::from_secs(30);
        for pending_proposals in [
            PendingProposalBucket::Zero,
            PendingProposalBucket::TwoOrMore,
        ] {
            let status = ResidentStatusInput {
                state: ResidentState::Paused,
                pending_proposals,
                last_episode: LastEpisodeKind::Approval,
            };
            let snapshot = StatusWindowSource::Snapshot {
                input: StatusWindowInput {
                    status,
                    review: None,
                },
                received_at,
            };
            for now in [expires_at, expires_at + Duration::from_secs(1)] {
                let [
                    StatusWindowCard::Resident(resident),
                    StatusWindowCard::Confirmation(confirmation),
                ] = StatusWindowCard::project(snapshot, now, FluentTheme::Light)
                else {
                    panic!("expected resident and confirmation cards in display order");
                };
                assert_eq!(snapshot.fresh_until(now), None);
                assert_eq!(
                    resident.lines,
                    [
                        "连接状态 · 未连接",
                        "待审核请求 · 暂无数据",
                        "最近活动 · 暂无数据"
                    ]
                );
                assert_eq!(confirmation.status.label_zh_cn(), "待确认动作状态不可用");
            }
        }
    }

    #[test]
    fn fresh_snapshot_restores_both_cards_after_expiry_or_disconnect() {
        let received_at = Instant::now();
        let now = received_at + STATUS_FRESHNESS_WINDOW;
        let status = ResidentStatusInput {
            state: ResidentState::Running,
            pending_proposals: PendingProposalBucket::Zero,
            last_episode: LastEpisodeKind::None,
        };
        let expired = StatusWindowSource::Snapshot {
            input: StatusWindowInput {
                status,
                review: None,
            },
            received_at,
        };
        let fresh = StatusWindowSource::Snapshot {
            input: StatusWindowInput {
                status,
                review: None,
            },
            received_at: now,
        };
        for (source, resident_label, confirmation_status) in [
            (expired, "连接状态 · 未连接", CardStatus::Unavailable),
            (fresh, "运行状态 · 运行中", CardStatus::NoPending),
            (
                StatusWindowSource::Disconnected,
                "连接状态 · 未连接",
                CardStatus::Unavailable,
            ),
            (fresh, "运行状态 · 运行中", CardStatus::NoPending),
        ] {
            let [
                StatusWindowCard::Resident(resident),
                StatusWindowCard::Confirmation(confirmation),
            ] = StatusWindowCard::project(source, now, FluentTheme::Light)
            else {
                panic!("expected resident and confirmation cards in display order");
            };
            assert_eq!(resident.lines[0], resident_label);
            assert_eq!(confirmation.status, confirmation_status);
        }
    }
}
